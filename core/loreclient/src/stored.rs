//! Whether contents a change names by address are on loreserver, whole and of the stated size. The questions go to the
//! repository of the change, and loreserver answers for what that one holds alone: content of another repository is not
//! there, whoever may read it.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use futures::{stream, TryStreamExt as _};
use lore_base::types::{Address, Fragment, FragmentFlags, FragmentReference, TypedBytes as _};
use lore_storage::{validate_fragment_list, FRAGMENT_SIZE_MINIMUM, FRAGMENT_SIZE_THRESHOLD};
use lore_transport::{ProtocolError, SessionPool};

use crate::change::Reason;
use crate::{error, Error, Repository};

/// How long one change may ask about its stored contents.
pub const STORED_CHECK_WITHIN: Duration = Duration::from_secs(5);

/// loreserver describes one fragment per question, so this many questions are open together.
const ASKED_AT_ONCE: usize = 256;

/// A content as the change states it, not empty.
pub(crate) struct Stated {
    /// The file's place in the change.
    pub at: usize,
    pub address: Address,
    pub size: u64,
}

impl Repository {
    /// Why contents of `stated` cannot be committed, by the place of their file. No content is read, only the list of
    /// fragments of one that has several.
    pub(crate) async fn unfit(&self, stated: &[Stated]) -> Result<BTreeMap<usize, Reason>, Error> {
        let sessions = &self.sessions().await?;
        let unfit = Mutex::new(BTreeMap::new());
        // Each once, as a file of equal parts names one fragment many times.
        let leaves = Mutex::new(BTreeMap::new());
        stream::iter(stated.iter().map(Ok))
            .try_for_each_concurrent(ASKED_AT_ONCE, async |file| {
                match self.fragments(sessions, file).await? {
                    Ok(named) => held(&leaves).extend(named.into_iter().map(|leaf| (leaf, file.at))),
                    Err(reason) => {
                        held(&unfit).insert(file.at, reason);
                    }
                }
                Ok(())
            })
            .await?;
        let leaves = leaves.into_inner().unwrap_or_else(PoisonError::into_inner);
        stream::iter(leaves.into_iter().map(Ok))
            .try_for_each_concurrent(ASKED_AT_ONCE, async |((address, size), at)| {
                let leaf = self.described(sessions, address).await?;
                if !leaf.is_some_and(|leaf| !is_list(&leaf) && leaf.size_content == size) {
                    held(&unfit).insert(at, Reason::Incomplete);
                }
                Ok(())
            })
            .await?;
        Ok(unfit.into_inner().unwrap_or_else(PoisonError::into_inner))
    }

    /// The fragments the list of `file` names, each with its size; none for a content of one fragment.
    async fn fragments(
        &self,
        sessions: &SessionPool,
        file: &Stated,
    ) -> Result<Result<Vec<(Address, u64)>, Reason>, Error> {
        let address = file.address;
        let Some(head) = self.described(sessions, address).await? else {
            return Ok(Err(Reason::NotStored));
        };
        if head.size_content != file.size {
            return Ok(Err(Reason::OtherSize));
        }
        if !is_list(&head) {
            return Ok(Ok(Vec::new()));
        }
        if file.size <= FRAGMENT_SIZE_THRESHOLD as u64 {
            return Ok(Err(Reason::Cut));
        }
        let read = || {
            let session = sessions.pick();
            async move { session.get(&address).await }
        };
        let Some((fragment, payload)) = self.asked(read).await? else {
            return Ok(Err(Reason::NotStored));
        };
        if validate_fragment_list(&fragment, &payload).is_err() {
            return Ok(Err(Reason::Cut));
        }
        let payload = payload.to_aligned::<FragmentReference>();
        Ok(cut(file, payload.as_type_slice()).ok_or(Reason::Cut))
    }

    async fn described(&self, sessions: &SessionPool, address: Address) -> Result<Option<Fragment>, Error> {
        self.asked(|| {
            let session = sessions.pick();
            async move { session.get_metadata(&address).await }
        })
        .await
    }

    /// The answer to `ask`, repeated while loreserver asks to slow down; `None` when it does not hold what was asked for.
    async fn asked<T, F>(&self, ask: impl Fn() -> F) -> Result<Option<T>, Error>
    where
        F: Future<Output = Result<T, ProtocolError>>,
    {
        let mut retry = lore_storage::store_retry();
        loop {
            match ask().await {
                Ok(answer) => return Ok(Some(answer)),
                Err(e) if e.is_not_found() || e.is_address_not_found() => return Ok(None),
                Err(e @ ProtocolError::SlowDown(_)) => {
                    if !retry.wait().await {
                        return Err(error(e, &self.token));
                    }
                }
                Err(e) => return Err(error(e, &self.token)),
            }
        }
    }
}

fn is_list(fragment: &Fragment) -> bool {
    fragment.flags & FragmentFlags::PayloadFragmented.bits() != 0
}

/// The fragments of `list` with their sizes, `None` unless it is one list over the whole file with no hole and no more
/// or larger parts than the CLI's cut can have. So one file asks for a bounded number of fragments.
fn cut(file: &Stated, list: &[FragmentReference]) -> Option<Vec<(Address, u64)>> {
    let most = file.size.div_ceil(FRAGMENT_SIZE_MINIMUM as u64);
    if list.len() as u64 > most || list.first()?.offset_content != 0 {
        return None;
    }
    let ends = list[1..].iter().map(|next| next.offset_content).chain([file.size]);
    list.iter()
        .zip(ends)
        .map(|(part, end)| {
            let size = end.checked_sub(part.offset_content)?;
            let address = Address {
                hash: part.hash,
                context: file.address.context,
            };
            (!part.is_hole() && size <= FRAGMENT_SIZE_THRESHOLD as u64).then_some((address, size))
        })
        .collect()
}

fn held<T>(shared: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}
