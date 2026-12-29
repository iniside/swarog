use opsapi::Status;
use subscriptionsapi::{Offers, MAX_ASKED_PRODUCTS};

use crate::Service;

#[tokio::test]
async fn nothing_is_offered_and_a_call_names_at_most_a_hundred_products() {
    let ask = |many| Service.list_offers(vec!["00000000-0000-4000-8000-000000000001".to_owned(); many]);
    assert_eq!(ask(0).await.unwrap(), []);
    assert_eq!(ask(MAX_ASKED_PRODUCTS).await.unwrap(), []);
    assert_eq!(ask(MAX_ASKED_PRODUCTS + 1).await.unwrap_err().status, Status::Invalid);
}
