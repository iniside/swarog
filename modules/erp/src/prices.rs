//! Sends the ERP's price lists to the store, whole, in one run per pass: apart from the catalogue and under a
//! claim of its own. The store cannot tell whether every batch of a run arrived, so the first call that fails
//! or is refused ends the pass and the run stays unfinished.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use opsapi::{Error, Status};
use storeapi::{PriceListDecl, PriceRowDecl, PriceRunAnswer, MAX_EXTERNAL_REF_BYTES, MAX_FEED_BATCH};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::feed::{currency_fault, fit, is_key, price_fault, reference_fault};
use crate::projection::SOURCE;
use crate::service::Service;
use crate::sync::{erp_error, spawn_ticking, Lease};

/// The row of `erp.sync_state` that holds the price pass's claim, run number and last error.
pub(crate) const PRICES_CLAIM: &str = "erp-prices";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PricesReport {
    pub(crate) lists: usize,
    pub(crate) rows: usize,
    /// What the store would refuse and was left out; the rest was sent all the same.
    pub(crate) error: Option<String>,
}

/// Why the store would refuse the list itself, whatever its rows.
pub(crate) fn list_fault(reference: &str, currency: &str) -> Option<String> {
    if !is_key(reference, MAX_EXTERNAL_REF_BYTES) {
        return Some(format!(
            "the reference must be 1..={MAX_EXTERNAL_REF_BYTES} bytes without control characters"
        ));
    }
    currency_fault(currency)
}

pub(crate) fn row_fault(row: &PriceRowDecl) -> Option<String> {
    if row.least_quantity < 1 {
        return Some("the least quantity must be at least 1".into());
    }
    reference_fault(&row.external_ref).or_else(|| price_fault(row.price))
}

/// The lists the store takes and what was left out of them, because one refused row fails its whole call.
fn judged(all: Vec<PriceListDecl>) -> (Vec<PriceListDecl>, Option<String>) {
    let mut times: HashMap<String, usize> = HashMap::new();
    for l in &all {
        *times.entry(l.reference.clone()).or_default() += 1;
    }
    let mut left_out = Vec::new();
    let mut kept = Vec::new();
    for mut l in all {
        let fault = if times[&l.reference] > 1 {
            Some("the ERP names this reference more than once".to_string())
        } else {
            list_fault(&l.reference, &l.currency)
        };
        if let Some(why) = fault {
            left_out.push(format!("list {:?}: {why}", l.reference));
            continue;
        }
        let what = format!("list {:?}", l.reference);
        let mut notes = Vec::new();
        l.name = fit(
            &l.name,
            storeapi::MAX_PRICE_LIST_NAME_BYTES,
            char::is_control,
            "name",
            &mut notes,
        )
        .unwrap_or_else(|| l.reference.clone());
        l.rows.retain(|r| match row_fault(r) {
            None => true,
            Some(why) => {
                left_out.push(format!("{what}, product {:?}: {why}", r.external_ref));
                false
            }
        });
        kept.push(l);
    }
    // Postgres text holds no NUL.
    let error = left_out
        .first()
        .map(|first| format!("{} left out of the price lists, first {first}", left_out.len()).replace('\0', ""));
    (kept, error)
}

/// The calls of one run, each within `MAX_FEED_BATCH` lists and rows; a list goes on in the next call.
fn batches(lists: &[PriceListDecl]) -> Vec<Vec<PriceListDecl>> {
    let mut calls: Vec<Vec<PriceListDecl>> = Vec::new();
    let mut rows = 0;
    for list in lists {
        let mut rest = list.rows.as_slice();
        loop {
            if rows == MAX_FEED_BATCH || calls.last().is_none_or(|c| c.len() == MAX_FEED_BATCH) {
                calls.push(Vec::new());
                rows = 0;
            }
            let (now, later) = rest.split_at(rest.len().min(MAX_FEED_BATCH - rows));
            rows += now.len();
            calls.last_mut().expect("a call was just pushed").push(PriceListDecl {
                reference: list.reference.clone(),
                name: list.name.clone(),
                currency: list.currency.clone(),
                rows: now.to_vec(),
            });
            rest = later;
            if rest.is_empty() {
                break;
            }
        }
    }
    calls
}

fn accepted(answer: Result<PriceRunAnswer, Error>) -> Result<(), Error> {
    match answer {
        Ok(PriceRunAnswer::Accepted) => Ok(()),
        Ok(PriceRunAnswer::Closed) => Err(Error::unavailable(
            "erp: the store closed the price run for a newer one",
        )),
        Err(e) if e.status == Status::NotFound => Err(Error::unavailable(
            "erp: the store does not take price lists yet; it runs an older version",
        )),
        Err(e) => Err(e),
    }
}

impl Service {
    /// One price pass when it is due and no other holds its claim; `None` otherwise.
    pub(crate) async fn run_prices(&self) -> Result<Option<PricesReport>, Error> {
        let Some(lease) = self.claim(PRICES_CLAIM, Instant::now()).await? else {
            return Ok(None);
        };
        let result = self.price_pass(&lease).await;
        let error = match &result {
            Ok(report) => report.error.clone(),
            Err(e) => Some(e.msg.clone()),
        };
        self.release(PRICES_CLAIM, &lease, error).await?;
        result.map(Some)
    }

    async fn price_pass(&self, lease: &Lease) -> Result<PricesReport, Error> {
        let lists = lease
            .call("price lists", async {
                self.adapter().price_lists().await.map_err(erp_error)
            })
            .await?;
        let Some(lists) = lists else {
            return Ok(PricesReport::default());
        };
        let (lists, error) = judged(lists);
        let store = self.price_lists()?;
        let run = lease.source_rev();
        for batch in batches(&lists) {
            accepted(
                lease
                    .call("put price lists", store.put_price_lists(SOURCE.into(), run, batch))
                    .await,
            )?;
        }
        accepted(
            lease
                .call("finish price run", store.finish_price_run(SOURCE.into(), run))
                .await,
        )?;
        Ok(PricesReport {
            lists: lists.len(),
            rows: lists.iter().map(|l| l.rows.len()).sum(),
            error,
        })
    }
}

pub(crate) fn spawn_price_worker(svc: Arc<Service>, stop: watch::Receiver<bool>) -> JoinHandle<()> {
    spawn_ticking(stop, move || {
        let svc = svc.clone();
        async move {
            match svc.run_prices().await {
                Ok(Some(report)) => tracing::debug!(?report, "erp: price pass done"),
                Ok(None) => {}
                Err(e) => tracing::warn!(error = %e.msg, "erp: a price pass failed"),
            }
        }
    })
}

#[cfg(test)]
#[path = "prices_tests.rs"]
mod tests;
