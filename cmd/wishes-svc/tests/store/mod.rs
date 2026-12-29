//! The `store` wishes-svc dials: it knows one family, whose products cost [`PRICE`] and have [`PIECES`] pieces, none
//! at first.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use opsapi::{Error, Identity};
use storeapi::{
    ApprovalState, ApprovalVerdict, AskedFamily, CartLine, CartQuote, CheckoutSession, CodeMatch, CompanyApproval,
    CompanyApprovalPage, CompanyOrder, CompanyOrderPage, CompanyPrice, CompanyQuote, DeliveryMethod, FamilyCard,
    FamilyFilter, FamilyPage, FamilySort, FamilyView, LocalText, Order, OrderPage, Orders, PaymentOption, ProductCheck,
    ProductPage, ProductView, ReceivedProduct, Storefront, WaitingApprovals,
};

pub const LAMP: &str = "00000000-0000-4000-8000-0000000000a1";
pub const LAMP_BLUE: &str = "00000000-0000-4000-8000-0000000000a2";

pub const PRICE: i64 = 1_000;
pub static PIECES: AtomicI64 = AtomicI64::new(0);

struct OneFamily;

pub fn listen(ca: &edge::DevCA) -> edge::RunningServer {
    let mut server = edge::Server::new();
    storerpc::orders_rpc::register_server(&mut server, Arc::new(OneFamily));
    storerpc::storefront_rpc::register_server(&mut server, Arc::new(OneFamily));
    server
        .listen("127.0.0.1:0".parse().unwrap(), ca)
        .expect("listen as store")
}

#[async_trait]
impl Orders for OneFamily {
    async fn family_product_ids(&self, product_id: String) -> Result<Vec<String>, Error> {
        let family = [LAMP, LAMP_BLUE];
        let known = family.contains(&product_id.as_str());
        Ok(family.iter().filter(|_| known).map(|id| id.to_string()).collect())
    }

    async fn order_owner(&self, _order_id: String) -> Result<Option<String>, Error> {
        unreachable!("no list asks this")
    }

    async fn find_order(&self, _order_id: String) -> Result<Option<Order>, Error> {
        unreachable!("no list asks this")
    }

    async fn received_products(
        &self,
        _user_id: String,
        _product_ids: Vec<String>,
    ) -> Result<Vec<ReceivedProduct>, Error> {
        unreachable!("no list asks this")
    }
}

#[async_trait]
impl Storefront for OneFamily {
    async fn family_cards(&self, mut product_ids: Vec<String>) -> Result<Vec<AskedFamily>, Error> {
        product_ids.retain(|id| [LAMP, LAMP_BLUE].contains(&id.as_str()));
        if product_ids.is_empty() {
            return Ok(Vec::new());
        }
        let card = FamilyCard {
            id: "00000000-0000-4000-8000-0000000000af".into(),
            source: "own".into(),
            name: "Lamp".into(),
            names: LocalText::default(),
            tagline: LocalText::default(),
            badge: LocalText::default(),
            tags: Vec::new(),
            category: None,
            image: None,
            rating: None,
            variants: Vec::new(),
        };
        Ok(vec![AskedFamily { product_ids, card }])
    }

    async fn check_products(&self, mut product_ids: Vec<String>) -> Result<Vec<ProductCheck>, Error> {
        product_ids.retain(|id| [LAMP, LAMP_BLUE].contains(&id.as_str()));
        let now = |product_id| ProductCheck {
            product_id,
            title: "Lamp".into(),
            source: "own".into(),
            price: PRICE,
            currency: "PLN".into(),
            on_sale: true,
            available: PIECES.load(Ordering::SeqCst),
        };
        Ok(product_ids.into_iter().map(now).collect())
    }

    async fn list_products(&self, _cursor: String, _limit: i64) -> Result<ProductPage, Error> {
        unreachable!("no list asks this")
    }

    async fn get_product(&self, _product_id: String) -> Result<ProductView, Error> {
        unreachable!("no list asks this")
    }

    async fn list_families(
        &self,
        _cursor: String,
        _limit: i64,
        _filter: Option<FamilyFilter>,
        _sort: Option<FamilySort>,
        _query: Option<String>,
        _facets: Option<bool>,
    ) -> Result<FamilyPage, Error> {
        unreachable!("no list asks this")
    }

    async fn get_family(&self, _family_id: String) -> Result<FamilyView, Error> {
        unreachable!("no list asks this")
    }

    async fn products_by_code(&self, _codes: Vec<String>) -> Result<Vec<CodeMatch>, Error> {
        unreachable!("no list asks this")
    }

    async fn list_delivery_methods(&self) -> Result<Vec<DeliveryMethod>, Error> {
        unreachable!("no list asks this")
    }

    async fn quote_cart(
        &self,
        _lines: Vec<CartLine>,
        _code: Option<String>,
        _delivery_method: Option<String>,
    ) -> Result<CartQuote, Error> {
        unreachable!("no list asks this")
    }

    async fn company_prices(
        &self,
        _identity: Identity,
        _company_id: String,
        _product_ids: Vec<String>,
    ) -> Result<Vec<CompanyPrice>, Error> {
        unreachable!("no list asks this")
    }

    async fn quote_company_cart(
        &self,
        _identity: Identity,
        _company_id: String,
        _lines: Vec<CartLine>,
        _code: Option<String>,
        _delivery_method: Option<String>,
        _approval_id: Option<String>,
    ) -> Result<CompanyQuote, Error> {
        unreachable!("no list asks this")
    }

    async fn list_payment_providers(&self) -> Result<Vec<PaymentOption>, Error> {
        unreachable!("no list asks this")
    }

    async fn start_checkout(
        &self,
        _identity: Identity,
        _lines: Vec<CartLine>,
        _idempotency_key: String,
        _delivery_method: Option<String>,
        _shown_total: Option<i64>,
        _code: Option<String>,
        _company_id: Option<String>,
        _approval_id: Option<String>,
    ) -> Result<Order, Error> {
        unreachable!("no list asks this")
    }

    async fn begin_payment(
        &self,
        _identity: Identity,
        _order_id: String,
        _provider: String,
        _return_url: Option<String>,
        _method: Option<String>,
    ) -> Result<CheckoutSession, Error> {
        unreachable!("no list asks this")
    }

    async fn my_orders(&self, _identity: Identity, _cursor: String, _limit: i64) -> Result<OrderPage, Error> {
        unreachable!("no list asks this")
    }

    async fn get_my_order(&self, _identity: Identity, _order_id: String) -> Result<Order, Error> {
        unreachable!("no list asks this")
    }

    async fn company_orders(
        &self,
        _identity: Identity,
        _company_id: String,
        _cursor: String,
        _limit: i64,
    ) -> Result<CompanyOrderPage, Error> {
        unreachable!("no list asks this")
    }

    async fn company_order(
        &self,
        _identity: Identity,
        _company_id: String,
        _order_id: String,
    ) -> Result<CompanyOrder, Error> {
        unreachable!("no list asks this")
    }

    async fn ask_company_approval(
        &self,
        _identity: Identity,
        _company_id: String,
        _lines: Vec<CartLine>,
        _idempotency_key: String,
        _delivery_method: Option<String>,
        _shown_total: i64,
        _code: Option<String>,
        _note: Option<String>,
    ) -> Result<CompanyApproval, Error> {
        unreachable!("no list asks this")
    }

    async fn my_company_approvals(
        &self,
        _identity: Identity,
        _company_id: String,
        _cursor: String,
        _limit: i64,
    ) -> Result<CompanyApprovalPage, Error> {
        unreachable!("no list asks this")
    }

    async fn my_company_approval(
        &self,
        _identity: Identity,
        _company_id: String,
        _approval_id: String,
    ) -> Result<CompanyApproval, Error> {
        unreachable!("no list asks this")
    }

    async fn revise_company_approval(
        &self,
        _identity: Identity,
        _company_id: String,
        _approval_id: String,
        _seen_state: Option<ApprovalState>,
        _seen_revision: i64,
        _lines: Vec<CartLine>,
        _idempotency_key: String,
        _delivery_method: Option<String>,
        _shown_total: i64,
        _code: Option<String>,
        _note: Option<String>,
    ) -> Result<CompanyApproval, Error> {
        unreachable!("no list asks this")
    }

    async fn withdraw_company_approval(
        &self,
        _identity: Identity,
        _company_id: String,
        _approval_id: String,
        _seen_state: Option<ApprovalState>,
        _seen_revision: i64,
    ) -> Result<CompanyApproval, Error> {
        unreachable!("no list asks this")
    }

    async fn company_approvals(
        &self,
        _identity: Identity,
        _company_id: String,
        _state: Option<ApprovalState>,
        _cursor: String,
        _limit: i64,
    ) -> Result<CompanyApprovalPage, Error> {
        unreachable!("no list asks this")
    }

    async fn waiting_company_approvals(
        &self,
        _identity: Identity,
        _company_id: String,
    ) -> Result<WaitingApprovals, Error> {
        unreachable!("no list asks this")
    }

    async fn company_approval(
        &self,
        _identity: Identity,
        _company_id: String,
        _approval_id: String,
    ) -> Result<CompanyApproval, Error> {
        unreachable!("no list asks this")
    }

    async fn decide_company_approval(
        &self,
        _identity: Identity,
        _company_id: String,
        _approval_id: String,
        _seen_revision: i64,
        _verdict: Option<ApprovalVerdict>,
        _comment: Option<String>,
    ) -> Result<CompanyApproval, Error> {
        unreachable!("no list asks this")
    }

    async fn put_card_on_order(
        &self,
        _identity: Identity,
        _order_id: String,
        _card_id: String,
    ) -> Result<Order, Error> {
        unreachable!("no list asks this")
    }

    async fn take_card_off_order(&self, _identity: Identity, _order_id: String) -> Result<Order, Error> {
        unreachable!("no list asks this")
    }

    async fn pay_order_with_card(&self, _identity: Identity, _order_id: String) -> Result<Order, Error> {
        unreachable!("no list asks this")
    }

    async fn cancel_order(&self, _identity: Identity, _order_id: String) -> Result<Order, Error> {
        unreachable!("no list asks this")
    }
}
