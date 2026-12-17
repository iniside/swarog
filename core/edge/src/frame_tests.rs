use super::*;

use futures::FutureExt;

#[tokio::test]
async fn frame_roundtrip_over_in_memory_stream() {
    let payload = b"hello edge frame";
    let framed = frame_bytes(payload).unwrap();
    assert_eq!(&framed[..4], &(payload.len() as u32).to_be_bytes());
    // `&[u8]` implements tokio's AsyncRead — read the frame straight back.
    let mut src = &framed[..];
    let got = read_frame(&mut src).await.unwrap();
    assert_eq!(got, payload);
}

#[tokio::test]
async fn write_then_read_roundtrips() {
    let payload = b"round trip via write_frame";
    let mut buf: Vec<u8> = Vec::new();
    write_frame(&mut buf, payload).await.unwrap();
    let mut src = &buf[..];
    assert_eq!(read_frame(&mut src).await.unwrap(), payload);
}

#[tokio::test]
async fn oversized_write_is_rejected() {
    // A payload one byte over the cap must be refused before any allocation of
    // the peer's read buffer.
    let big = vec![0u8; MAX_FRAME + 1];
    let mut buf: Vec<u8> = Vec::new();
    let err = write_frame(&mut buf, &big).await.unwrap_err();
    assert!(matches!(err, Error::FrameTooLarge { .. }));
    assert!(buf.is_empty(), "nothing should be written for an oversized frame");
}

#[tokio::test]
async fn oversized_length_prefix_is_rejected_on_read() {
    // A corrupt/malicious length prefix claiming > MAX_FRAME must be rejected
    // without attempting the (huge) allocation.
    let mut framed = ((MAX_FRAME as u32) + 1).to_be_bytes().to_vec();
    framed.extend_from_slice(b"whatever");
    let mut src = &framed[..];
    let err = read_frame(&mut src).await.unwrap_err();
    assert!(matches!(err, Error::FrameTooLarge { .. }));
}

#[tokio::test]
async fn truncated_frame_is_unexpected_eof() {
    // Claims 100 bytes, supplies 3 → the read of the body hits EOF early.
    let mut framed = 100u32.to_be_bytes().to_vec();
    framed.extend_from_slice(b"abc");
    let mut src = &framed[..];
    let err = read_frame(&mut src).await.unwrap_err();
    match err {
        Error::Io(e) => assert_eq!(e.kind(), std::io::ErrorKind::UnexpectedEof),
        other => panic!("expected Io(UnexpectedEof), got {other:?}"),
    }
}

// Property-ish: random byte payloads of varied lengths survive the frame
// round-trip exactly (a lightweight stand-in for the Go fuzz seed corpus).
#[tokio::test]
async fn random_payloads_survive_roundtrip() {
    // A cheap deterministic LCG — no extra dev-dep, reproducible.
    let mut state: u64 = 0x9E3779B97F4A7C15;
    let mut next = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 33) as u32
    };
    for _ in 0..200 {
        let len = (next() % 4096) as usize;
        let payload: Vec<u8> = (0..len).map(|_| (next() & 0xff) as u8).collect();
        let framed = frame_bytes(&payload).unwrap();
        let mut src = &framed[..];
        let got = read_frame(&mut src).await.unwrap();
        assert_eq!(got, payload);
    }
}

// --- Property test (port of Go's TestPropFrameRoundTrip in edge/prop_test.go) ---
//
// For any payload up to ~8 KiB, frame_bytes followed by read_frame yields the
// original bytes exactly. proptest drives generation (with shrinking on failure),
// unlike the deterministic LCG sweep above.
use proptest::prelude::*;

proptest! {
    #[test]
    fn prop_frame_roundtrip(payload in proptest::collection::vec(any::<u8>(), 0..8usize << 10)) {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        rt.block_on(async {
            let framed = frame_bytes(&payload).unwrap();
            let mut src = &framed[..];
            let got = read_frame(&mut src).await.unwrap();
            prop_assert_eq!(got, payload);
            Ok(())
        })?;
    }
}

// An exhausted budget leaves the body unread: the read stays pending after the
// prefix, and dropping it (the grace reap) hands back the permits it had queued for.
#[tokio::test]
async fn budgeted_read_waits_for_permits_before_reading_the_body() {
    let payload = vec![7u8; 100];
    let budget = Arc::new(Semaphore::new(150));
    let held = budget.clone().acquire_many_owned(100).await.unwrap();
    let (mut tx, mut rx) = tokio::io::duplex(1024);
    tx.write_all(&frame_bytes(&payload).unwrap()).await.unwrap();

    {
        let mut read = std::pin::pin!(read_frame_budgeted(&mut rx, 1024, &budget));
        assert!(read.as_mut().now_or_never().is_none(), "the read must wait for budget");
    }
    assert_eq!(budget.available_permits(), 50, "a dropped waiter returns its permits");
    let mut body = vec![0u8; 100];
    rx.read_exact(&mut body).await.unwrap();
    assert_eq!(body, payload, "the body must still be unread");

    tx.write_all(&frame_bytes(&payload).unwrap()).await.unwrap();
    let mut read = std::pin::pin!(read_frame_budgeted(&mut rx, 1024, &budget));
    assert!(read.as_mut().now_or_never().is_none());
    drop(held);
    let (got, permit) = read.await.unwrap();
    assert_eq!(got, payload);
    assert_eq!(permit.num_permits(), 100);
    assert_eq!(budget.available_permits(), 50);
    drop(permit);
    assert_eq!(budget.available_permits(), 150);
}

// The length check runs before the budget: an oversize prefix fails at once even
// with no permits available.
#[tokio::test]
async fn budgeted_read_rejects_oversize_before_waiting() {
    let budget = Arc::new(Semaphore::new(0));
    let framed = frame_bytes(&[0u8; 10]).unwrap();
    let mut src: &[u8] = &framed;
    let err = read_frame_budgeted(&mut src, 5, &budget)
        .now_or_never()
        .expect("must not wait")
        .unwrap_err();
    assert!(matches!(err, Error::FrameTooLarge { size: 10, max: 5 }), "{err:?}");
}

// A frame followed by the end of the stream reads clean; one byte past the frame is
// an error, not ignored.
#[tokio::test]
async fn frame_end_requires_end_of_stream() {
    let framed = frame_bytes(b"one frame").unwrap();
    let mut src = &framed[..];
    read_frame(&mut src).await.unwrap();
    read_frame_end(&mut src).await.unwrap();

    let mut trailing = framed.clone();
    trailing.push(0);
    let mut src = &trailing[..];
    read_frame(&mut src).await.unwrap();
    assert!(matches!(read_frame_end(&mut src).await, Err(Error::Stream(_))));
}
