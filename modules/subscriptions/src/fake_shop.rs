//! A scripted `store` and `payments`, for the tests here and those of `cmd/subscriptions-svc`.

use std::sync::Mutex;

use async_trait::async_trait;
use opsapi::{Error, Identity, Status};
use paymentsapi::{ProviderStatus, Providers};
use storeapi::{
    ApprovalState, ApprovalVerdict, AskedFamily, CardVariant, CartLine, CartQuote, CheckoutSession, CodeMatch,
    CompanyApproval, CompanyApprovalPage, CompanyOrder, CompanyOrderPage, CompanyPrice, CompanyQuote, DeliveryMethod,
    FamilyCard, FamilyFilter, FamilyPage, FamilySort, FamilyView, LocalText, Offer, Order, OrderPage, PaymentOption,
    PriceSource, Product, ProductCheck, ProductKind, ProductPage, ProductView, StockView, Storefront, WaitingApprovals,
};

/// The products are `(id, title, on sale)`, each a family of its own.
pub(crate) struct FakeShop {
    pub(crate) products: Mutex<Vec<(String, String, bool)>>,
    /// Every question to the store fails with it.
    pub(crate) store_fails: Mutex<Option<Status>>,
    pub(crate) armed: Mutex<Result<bool, Status>>,
    /// How many ids each `check_products` named.
    pub(crate) checked: Mutex<Vec<usize>>,
}

impl FakeShop {
    pub(crate) fn new() -> FakeShop {
        FakeShop {
            products: Mutex::new(Vec::new()),
            store_fails: Mutex::new(None),
            armed: Mutex::new(Ok(true)),
            checked: Mutex::new(Vec::new()),
        }
    }

    fn known(&self) -> Result<Vec<(String, String, bool)>, Error> {
        match *self.store_fails.lock().unwrap() {
            Some(status) => Err(Error::new(status, "scripted answer")),
            None => Ok(self.products.lock().unwrap().clone()),
        }
    }
}

#[async_trait]
impl Providers for FakeShop {
    async fn provider_status(&self) -> Result<ProviderStatus, Error> {
        let armed = *self.armed.lock().unwrap();
        let armed = armed.map_err(|status| Error::new(status, "scripted answer"))?;
        Ok(ProviderStatus { armed })
    }
}

#[async_trait]
impl Storefront for FakeShop {
    async fn check_products(&self, product_ids: Vec<String>) -> Result<Vec<ProductCheck>, Error> {
        if product_ids.len() > storeapi::MAX_CART_LINES {
            return Err(Error::invalid("too many products"));
        }
        self.checked.lock().unwrap().push(product_ids.len());
        let known = self.known()?.into_iter().filter(|(id, ..)| product_ids.contains(id));
        Ok(known
            .map(|(product_id, title, on_sale)| ProductCheck {
                product_id,
                title,
                source: "own".into(),
                price: 1_000,
                currency: "PLN".into(),
                on_sale,
                available: 0,
            })
            .collect())
    }

    async fn get_product(&self, product_id: String) -> Result<ProductView, Error> {
        let found = self.known()?.into_iter().find(|(id, ..)| *id == product_id);
        let (id, title, active) = found.ok_or_else(|| Error::not_found("no such product"))?;
        Ok(ProductView {
            product: Product {
                id,
                source: "own".into(),
                external_ref: "REF".into(),
                kind: ProductKind::Physical,
                title,
                description: String::new(),
            },
            offer: Offer {
                price: 1_000,
                price_source: PriceSource::Fiat,
                currency: "PLN".into(),
                available_from: None,
                available_until: None,
                active,
            },
            stock: StockView { available: 0 },
            reduction: None,
        })
    }

    async fn list_families(
        &self,
        _cursor: String,
        _limit: i64,
        _filter: Option<FamilyFilter>,
        _sort: Option<FamilySort>,
        query: Option<String>,
        _facets: Option<bool>,
    ) -> Result<FamilyPage, Error> {
        let query = query.unwrap_or_default().to_lowercase();
        let on_sale = self.known()?.into_iter();
        let found = on_sale.filter(|(_, title, on_sale)| *on_sale && title.to_lowercase().contains(&query));
        let card = |(id, title, _): (String, String, bool)| FamilyCard {
            id: id.clone(),
            source: "own".into(),
            name: title.clone(),
            names: LocalText::default(),
            tagline: LocalText::default(),
            badge: LocalText::default(),
            tags: Vec::new(),
            category: None,
            image: None,
            rating: None,
            variants: vec![CardVariant {
                product_id: id,
                code: Some("REF".into()),
                title: Some(title),
                titles: LocalText::default(),
                axes: Vec::new(),
                price: 1_000,
                currency: "PLN".into(),
                available: 0,
                vat_rate_bp: None,
                reduction: None,
                filtered_out: false,
            }],
        };
        Ok(FamilyPage {
            items: found.map(card).collect(),
            next_cursor: String::new(),
            facets: None,
            suggestion: None,
        })
    }

    async fn list_products(&self, _cursor: String, _limit: i64) -> Result<ProductPage, Error> {
        unreachable!("no subscription asks this")
    }

    async fn get_family(&self, _family_id: String) -> Result<FamilyView, Error> {
        unreachable!("no subscription asks this")
    }

    async fn family_cards(&self, _product_ids: Vec<String>) -> Result<Vec<AskedFamily>, Error> {
        unreachable!("no subscription asks this")
    }

    async fn products_by_code(&self, _codes: Vec<String>) -> Result<Vec<CodeMatch>, Error> {
        unreachable!("no subscription asks this")
    }

    async fn list_delivery_methods(&self) -> Result<Vec<DeliveryMethod>, Error> {
        self.known()?;
        Ok(vec![DeliveryMethod {
            key: "courier".into(),
            names: LocalText {
                pl: Some("Kurier".into()),
                en: Some("Courier".into()),
            },
            price: 1_500,
            currency: "PLN".into(),
            free_from: None,
            estimated_days: 2,
            kind: Default::default(),
        }])
    }

    async fn quote_cart(
        &self,
        _lines: Vec<CartLine>,
        _code: Option<String>,
        _delivery_method: Option<String>,
    ) -> Result<CartQuote, Error> {
        unreachable!("no subscription asks this")
    }

    async fn company_prices(
        &self,
        _identity: Identity,
        _company_id: String,
        _product_ids: Vec<String>,
    ) -> Result<Vec<CompanyPrice>, Error> {
        unreachable!("no subscription asks this")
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
        unreachable!("no subscription asks this")
    }

    async fn list_payment_providers(&self) -> Result<Vec<PaymentOption>, Error> {
        unreachable!("no subscription asks this")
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
        unreachable!("no subscription asks this")
    }

    async fn begin_payment(
        &self,
        _identity: Identity,
        _order_id: String,
        _provider: String,
        _return_url: Option<String>,
        _method: Option<String>,
    ) -> Result<CheckoutSession, Error> {
        unreachable!("no subscription asks this")
    }

    async fn my_orders(&self, _identity: Identity, _cursor: String, _limit: i64) -> Result<OrderPage, Error> {
        unreachable!("no subscription asks this")
    }

    async fn get_my_order(&self, _identity: Identity, _order_id: String) -> Result<Order, Error> {
        unreachable!("no subscription asks this")
    }

    async fn company_orders(
        &self,
        _identity: Identity,
        _company_id: String,
        _cursor: String,
        _limit: i64,
    ) -> Result<CompanyOrderPage, Error> {
        unreachable!("no subscription asks this")
    }

    async fn company_order(
        &self,
        _identity: Identity,
        _company_id: String,
        _order_id: String,
    ) -> Result<CompanyOrder, Error> {
        unreachable!("no subscription asks this")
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
        unreachable!("no subscription asks this")
    }

    async fn my_company_approvals(
        &self,
        _identity: Identity,
        _company_id: String,
        _cursor: String,
        _limit: i64,
    ) -> Result<CompanyApprovalPage, Error> {
        unreachable!("no subscription asks this")
    }

    async fn my_company_approval(
        &self,
        _identity: Identity,
        _company_id: String,
        _approval_id: String,
    ) -> Result<CompanyApproval, Error> {
        unreachable!("no subscription asks this")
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
        unreachable!("no subscription asks this")
    }

    async fn withdraw_company_approval(
        &self,
        _identity: Identity,
        _company_id: String,
        _approval_id: String,
        _seen_state: Option<ApprovalState>,
        _seen_revision: i64,
    ) -> Result<CompanyApproval, Error> {
        unreachable!("no subscription asks this")
    }

    async fn company_approvals(
        &self,
        _identity: Identity,
        _company_id: String,
        _state: Option<ApprovalState>,
        _cursor: String,
        _limit: i64,
    ) -> Result<CompanyApprovalPage, Error> {
        unreachable!("no subscription asks this")
    }

    async fn waiting_company_approvals(
        &self,
        _identity: Identity,
        _company_id: String,
    ) -> Result<WaitingApprovals, Error> {
        unreachable!("no subscription asks this")
    }

    async fn company_approval(
        &self,
        _identity: Identity,
        _company_id: String,
        _approval_id: String,
    ) -> Result<CompanyApproval, Error> {
        unreachable!("no subscription asks this")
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
        unreachable!("no subscription asks this")
    }

    async fn put_card_on_order(
        &self,
        _identity: Identity,
        _order_id: String,
        _card_id: String,
    ) -> Result<Order, Error> {
        unreachable!("no subscription asks this")
    }

    async fn take_card_off_order(&self, _identity: Identity, _order_id: String) -> Result<Order, Error> {
        unreachable!("no subscription asks this")
    }

    async fn pay_order_with_card(&self, _identity: Identity, _order_id: String) -> Result<Order, Error> {
        unreachable!("no subscription asks this")
    }

    async fn cancel_order(&self, _identity: Identity, _order_id: String) -> Result<Order, Error> {
        unreachable!("no subscription asks this")
    }
}
