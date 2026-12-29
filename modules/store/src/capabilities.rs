use async_trait::async_trait;
use opsapi::{Error, Identity};
use storeapi::{
    ApprovalState, ApprovalVerdict, AskedFamily, CartLine, CartQuote, CatalogFeed, CheckoutSession, CodeMatch,
    CompanyApproval, CompanyApprovalPage, CompanyOrder, CompanyOrderPage, CompanyPrice, CompanyQuote, DeliveryMethod,
    FamilyFilter, FamilyPage, FamilySort, FamilyView, Fulfillment, MediaDecl, MediaListOutcome, Order, OrderPage,
    OrderProblems, Orders, PartialRefundAnswer, PartialRefunds, PaymentOption, PriceListDecl, PriceLists,
    PriceRunAnswer, ProblemAnswer, ProblemChoice, ProductCheck, ProductDecl, ProductPage, ProductView, ReceivedProduct,
    RecurringCart, RecurringCharge, RecurringGiveUp, RecurringOrderAnswer, RecurringOrders, RecurringPriceAnswer,
    RefundPieces, StockLevel, Storefront, WaitingApprovals,
};

use crate::company_approvals::ApprovalRequest;
use crate::orders::CheckoutRequest;
use crate::service::Service;

#[async_trait]
impl Storefront for Service {
    async fn list_products(&self, cursor: String, limit: i64) -> Result<ProductPage, Error> {
        Service::list_products(self, cursor, limit).await
    }

    async fn get_product(&self, product_id: String) -> Result<ProductView, Error> {
        Service::get_product(self, product_id).await
    }

    async fn list_families(
        &self,
        cursor: String,
        limit: i64,
        filter: Option<FamilyFilter>,
        sort: Option<FamilySort>,
        query: Option<String>,
        facets: Option<bool>,
    ) -> Result<FamilyPage, Error> {
        Service::list_families(self, cursor, limit, filter, sort, query, facets).await
    }

    async fn get_family(&self, family_id: String) -> Result<FamilyView, Error> {
        Service::get_family(self, family_id).await
    }

    async fn family_cards(&self, product_ids: Vec<String>) -> Result<Vec<AskedFamily>, Error> {
        Service::family_cards(self, product_ids).await
    }

    async fn products_by_code(&self, codes: Vec<String>) -> Result<Vec<CodeMatch>, Error> {
        Service::products_by_code(self, codes).await
    }

    async fn list_delivery_methods(&self) -> Result<Vec<DeliveryMethod>, Error> {
        Service::list_delivery_methods(self).await
    }

    async fn check_products(&self, product_ids: Vec<String>) -> Result<Vec<ProductCheck>, Error> {
        Service::check_products(self, product_ids).await
    }

    async fn quote_cart(
        &self,
        lines: Vec<CartLine>,
        code: Option<String>,
        delivery_method: Option<String>,
    ) -> Result<CartQuote, Error> {
        Service::quote_cart(self, lines, code, delivery_method).await
    }

    async fn company_prices(
        &self,
        identity: Identity,
        company_id: String,
        product_ids: Vec<String>,
    ) -> Result<Vec<CompanyPrice>, Error> {
        Service::company_prices(self, identity, company_id, product_ids).await
    }

    async fn quote_company_cart(
        &self,
        identity: Identity,
        company_id: String,
        lines: Vec<CartLine>,
        code: Option<String>,
        delivery_method: Option<String>,
        approval_id: Option<String>,
    ) -> Result<CompanyQuote, Error> {
        Service::quote_company_cart(self, identity, company_id, lines, code, delivery_method, approval_id).await
    }

    async fn list_payment_providers(&self) -> Result<Vec<PaymentOption>, Error> {
        Service::payment_options(self).await
    }

    async fn start_checkout(
        &self,
        identity: Identity,
        lines: Vec<CartLine>,
        idempotency_key: String,
        delivery_method: Option<String>,
        shown_total: Option<i64>,
        code: Option<String>,
        company_id: Option<String>,
        approval_id: Option<String>,
    ) -> Result<Order, Error> {
        let request = CheckoutRequest {
            lines,
            key: idempotency_key,
            delivery_method,
            shown_total,
            code,
            company_id,
            approval_id,
        };
        Service::checkout(self, identity, request).await
    }

    async fn begin_payment(
        &self,
        identity: Identity,
        order_id: String,
        provider: String,
        return_url: Option<String>,
        method: Option<String>,
    ) -> Result<CheckoutSession, Error> {
        Service::begin_payment(self, identity, order_id, provider, return_url, method).await
    }

    async fn my_orders(&self, identity: Identity, cursor: String, limit: i64) -> Result<OrderPage, Error> {
        Service::my_orders(self, identity, cursor, limit).await
    }

    async fn get_my_order(&self, identity: Identity, order_id: String) -> Result<Order, Error> {
        Service::get_my_order(self, identity, order_id).await
    }

    async fn company_orders(
        &self,
        identity: Identity,
        company_id: String,
        cursor: String,
        limit: i64,
    ) -> Result<CompanyOrderPage, Error> {
        Service::company_orders(self, identity, company_id, cursor, limit).await
    }

    async fn company_order(
        &self,
        identity: Identity,
        company_id: String,
        order_id: String,
    ) -> Result<CompanyOrder, Error> {
        Service::company_order(self, identity, company_id, order_id).await
    }

    async fn ask_company_approval(
        &self,
        identity: Identity,
        company_id: String,
        lines: Vec<CartLine>,
        idempotency_key: String,
        delivery_method: Option<String>,
        shown_total: i64,
        code: Option<String>,
        note: Option<String>,
    ) -> Result<CompanyApproval, Error> {
        let request = ApprovalRequest {
            lines,
            key: idempotency_key,
            delivery_method,
            shown_total,
            code,
            note,
        };
        Service::ask_company_approval(self, identity, company_id, request).await
    }

    async fn my_company_approvals(
        &self,
        identity: Identity,
        company_id: String,
        cursor: String,
        limit: i64,
    ) -> Result<CompanyApprovalPage, Error> {
        Service::my_company_approvals(self, identity, company_id, cursor, limit).await
    }

    async fn my_company_approval(
        &self,
        identity: Identity,
        company_id: String,
        approval_id: String,
    ) -> Result<CompanyApproval, Error> {
        Service::my_company_approval(self, identity, company_id, approval_id).await
    }

    async fn revise_company_approval(
        &self,
        identity: Identity,
        company_id: String,
        approval_id: String,
        seen_state: Option<ApprovalState>,
        seen_revision: i64,
        lines: Vec<CartLine>,
        idempotency_key: String,
        delivery_method: Option<String>,
        shown_total: i64,
        code: Option<String>,
        note: Option<String>,
    ) -> Result<CompanyApproval, Error> {
        let request = ApprovalRequest {
            lines,
            key: idempotency_key,
            delivery_method,
            shown_total,
            code,
            note,
        };
        Service::revise_company_approval(
            self,
            identity,
            company_id,
            approval_id,
            seen_state,
            seen_revision,
            request,
        )
        .await
    }

    async fn withdraw_company_approval(
        &self,
        identity: Identity,
        company_id: String,
        approval_id: String,
        seen_state: Option<ApprovalState>,
        seen_revision: i64,
    ) -> Result<CompanyApproval, Error> {
        Service::withdraw_company_approval(self, identity, company_id, approval_id, seen_state, seen_revision).await
    }

    async fn company_approvals(
        &self,
        identity: Identity,
        company_id: String,
        state: Option<ApprovalState>,
        cursor: String,
        limit: i64,
    ) -> Result<CompanyApprovalPage, Error> {
        Service::company_approvals(self, identity, company_id, state, cursor, limit).await
    }

    async fn waiting_company_approvals(
        &self,
        identity: Identity,
        company_id: String,
    ) -> Result<WaitingApprovals, Error> {
        Service::waiting_company_approvals(self, identity, company_id).await
    }

    async fn company_approval(
        &self,
        identity: Identity,
        company_id: String,
        approval_id: String,
    ) -> Result<CompanyApproval, Error> {
        Service::company_approval(self, identity, company_id, approval_id).await
    }

    async fn decide_company_approval(
        &self,
        identity: Identity,
        company_id: String,
        approval_id: String,
        seen_revision: i64,
        verdict: Option<ApprovalVerdict>,
        comment: Option<String>,
    ) -> Result<CompanyApproval, Error> {
        Service::decide_company_approval(self, identity, company_id, approval_id, seen_revision, verdict, comment).await
    }

    async fn put_card_on_order(&self, identity: Identity, order_id: String, card_id: String) -> Result<Order, Error> {
        Service::put_card_on_order(self, identity, order_id, card_id).await
    }

    async fn take_card_off_order(&self, identity: Identity, order_id: String) -> Result<Order, Error> {
        Service::take_card_off_order(self, identity, order_id).await
    }

    async fn pay_order_with_card(&self, identity: Identity, order_id: String) -> Result<Order, Error> {
        Service::pay_order_with_card(self, identity, order_id).await
    }

    async fn cancel_order(&self, identity: Identity, order_id: String) -> Result<Order, Error> {
        Service::cancel_order(self, identity, order_id).await
    }
}

#[async_trait]
impl CatalogFeed for Service {
    async fn upsert_products(&self, source: String, decls: Vec<ProductDecl>) -> Result<(), Error> {
        Service::upsert_products(self, source, decls).await
    }

    async fn set_stock(
        &self,
        source: String,
        levels: Vec<StockLevel>,
        reflected_orders: Vec<String>,
    ) -> Result<(), Error> {
        Service::set_stock(self, source, levels, reflected_orders).await
    }

    async fn retire(&self, source: String, external_ref: String) -> Result<(), Error> {
        Service::retire(self, source, external_ref).await
    }

    async fn upload_media(&self, data: String) -> Result<storeapi::MediaFile, Error> {
        Service::upload_media(self, data).await
    }

    async fn replace_media(
        &self,
        source: String,
        external_ref: String,
        media: Vec<MediaDecl>,
    ) -> Result<MediaListOutcome, Error> {
        Service::replace_media(self, source, external_ref, media).await
    }
}

#[async_trait]
impl PriceLists for Service {
    async fn put_price_lists(
        &self,
        source: String,
        run: i64,
        lists: Vec<PriceListDecl>,
    ) -> Result<PriceRunAnswer, Error> {
        Service::put_price_lists(self, source, run, lists).await
    }

    async fn finish_price_run(&self, source: String, run: i64) -> Result<PriceRunAnswer, Error> {
        Service::finish_price_run(self, source, run).await
    }
}

#[async_trait]
impl Orders for Service {
    async fn order_owner(&self, order_id: String) -> Result<Option<String>, Error> {
        Service::order_owner(self, order_id).await
    }

    async fn find_order(&self, order_id: String) -> Result<Option<Order>, Error> {
        self.load_order(&order_id).await
    }

    async fn received_products(
        &self,
        user_id: String,
        product_ids: Vec<String>,
    ) -> Result<Vec<ReceivedProduct>, Error> {
        Service::received_products(self, user_id, product_ids).await
    }

    async fn family_product_ids(&self, product_id: String) -> Result<Vec<String>, Error> {
        Service::family_product_ids(self, product_id).await
    }
}

#[async_trait]
impl Fulfillment for Service {
    async fn report_fulfilled(
        &self,
        order_id: String,
        fulfiller: String,
        idempotency_key: String,
    ) -> Result<(), Error> {
        Service::report_fulfilled(self, order_id, fulfiller, idempotency_key).await
    }
}

#[async_trait]
impl PartialRefunds for Service {
    async fn ask_partial_refund(
        &self,
        order_id: String,
        key: String,
        lines: Vec<RefundPieces>,
        lines_amount: i64,
        delivery_amount: i64,
    ) -> Result<PartialRefundAnswer, Error> {
        Service::ask_partial_refund(self, order_id, key, lines, lines_amount, delivery_amount).await
    }

    async fn find_partial_refund(&self, refund_id: String) -> Result<Option<storeapi::PartialRefund>, Error> {
        Service::find_partial_refund(self, &refund_id).await
    }

    async fn find_partial_refund_by_key(&self, key: String) -> Result<Option<storeapi::PartialRefundByKey>, Error> {
        Service::find_partial_refund_by_key(self, &key).await
    }
}

#[async_trait]
impl OrderProblems for Service {
    async fn choose_on_problem(
        &self,
        user_id: String,
        order_id: String,
        choice: ProblemChoice,
    ) -> Result<ProblemAnswer, Error> {
        Service::choose_on_problem(self, &user_id, &order_id, choice).await
    }
}

#[async_trait]
impl RecurringOrders for Service {
    async fn recurring_price(&self, cart: RecurringCart) -> Result<RecurringPriceAnswer, Error> {
        Service::recurring_price(self, cart).await
    }

    async fn open_recurring_order(
        &self,
        user_id: String,
        key: String,
        cart: RecurringCart,
        most_total: i64,
    ) -> Result<RecurringOrderAnswer, Error> {
        Service::open_recurring_order(self, &user_id, &key, cart, most_total).await
    }

    async fn charge_recurring_order(&self, order_id: String, method_id: String) -> Result<RecurringCharge, Error> {
        Service::charge_recurring_order(self, &order_id, &method_id).await
    }

    async fn give_up_recurring_order(&self, order_id: String) -> Result<RecurringGiveUp, Error> {
        Service::give_up_recurring_order(self, &order_id).await
    }
}
