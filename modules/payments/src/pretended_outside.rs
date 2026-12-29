use super::*;

/// Runs a statement that changes what the provider holds and returns the changed row as `changed`, and tells it.
macro_rules! told {
    ($kind:literal, $change:literal) => {
        concat!(
            "WITH changed AS (",
            $change,
            " RETURNING *), told AS (INSERT INTO payments.fake_events (kind, data) SELECT '",
            $kind,
            "', to_jsonb(changed) FROM changed) SELECT to_jsonb(changed)::text FROM changed"
        )
    };
}

impl Pretended {
    async fn changed<T: DeserializeOwned>(&self, change: Asked<'_>) -> T {
        read(&self.ask(change).await.unwrap().expect("nothing to change")).unwrap()
    }

    /// Later payments with the method, and refunds and cancellations of its payments, behave as `card`.
    pub(crate) async fn change_card(&self, method_ref: &str, card: Card) {
        sqlx::query(
            "WITH m AS (UPDATE payments.fake_methods SET card = $2 WHERE ref = $1) \
             UPDATE payments.fake_payments SET card = $2 WHERE method_ref = $1",
        )
        .bind(method_ref)
        .bind(card.word())
        .execute(&self.pool)
        .await
        .unwrap();
    }

    /// The key of the saving, charge or refund `id` is `hours` old.
    pub(crate) async fn age_key(&self, id: &str, hours: i32) {
        sqlx::query(
            "UPDATE payments.fake_keys SET made_at = now() - make_interval(hours => $2) \
              WHERE key IN ('saving/' || $1, 'charge/' || $1, 'refund/' || $1)",
        )
        .bind(id)
        .bind(hours)
        .execute(&self.pool)
        .await
        .unwrap();
    }

    /// Puts a payment into another state: one that was declined is paid after all, or a bank takes its time.
    pub(crate) async fn move_payment(&self, payment_ref: &str, state: ChargeState) -> HeldCharge {
        const SQL: &str = told!("charge", "UPDATE payments.fake_payments SET state = $2 WHERE ref = $1");
        let word = match state {
            ChargeState::Pending => "pending",
            ChargeState::Succeeded => "succeeded",
            ChargeState::Declined(_) => "declined",
            ChargeState::NeedsCustomer => "needs_customer",
            ChargeState::Cancelled => "cancelled",
        };
        self.changed::<Payment>(sqlx::query_scalar(SQL).bind(payment_ref).bind(word))
            .await
            .into()
    }

    /// The payment was made a minute ago, so an undecided one of the card for it is decided when it is asked for.
    pub(crate) async fn age_payment(&self, payment_ref: &str) {
        sqlx::query("UPDATE payments.fake_payments SET created_at = created_at - interval '1 minute' WHERE ref = $1")
            .bind(payment_ref)
            .execute(&self.pool)
            .await
            .unwrap();
    }

    /// A refund made at the provider, without our mark.
    pub(crate) async fn refund_outside(&self, payment_ref: &str, amount: i64, currency: &str) -> HeldRefund {
        let question = sqlx::query_scalar("SELECT payments.fake_make_refund(NULL, $1, $2, $3)::text")
            .bind(payment_ref)
            .bind(amount)
            .bind(currency);
        self.request::<Refund>(question).await.unwrap().into()
    }

    /// Puts a refund into another state, as when one that was made fails later.
    pub(crate) async fn move_refund(&self, refund_ref: &str, state: RefundState) -> HeldRefund {
        const SQL: &str = told!("refund", "UPDATE payments.fake_refunds SET state = $2 WHERE ref = $1");
        let word = match state {
            RefundState::Pending => "pending",
            RefundState::Made => "made",
            RefundState::Failed => "failed",
        };
        self.changed::<Refund>(sqlx::query_scalar(SQL).bind(refund_ref).bind(word))
            .await
            .into()
    }

    pub(crate) async fn open_dispute(&self, payment_ref: &str, amount: i64) -> HeldDispute {
        const SQL: &str = told!(
            "dispute",
            "INSERT INTO payments.fake_disputes (payment_ref, amount, currency) \
             SELECT ref, $2, currency FROM payments.fake_payments WHERE ref = $1 AND state = 'succeeded'"
        );
        self.changed::<Dispute>(sqlx::query_scalar(SQL).bind(payment_ref).bind(amount))
            .await
            .into()
    }

    pub(crate) async fn move_dispute(&self, dispute_ref: &str, state: DisputeState) -> HeldDispute {
        const SQL: &str = told!("dispute", "UPDATE payments.fake_disputes SET state = $2 WHERE ref = $1");
        let word = match state {
            DisputeState::Opened => "opened",
            DisputeState::Won => "won",
            DisputeState::Lost => "lost",
        };
        self.changed::<Dispute>(sqlx::query_scalar(SQL).bind(dispute_ref).bind(word))
            .await
            .into()
    }
}
