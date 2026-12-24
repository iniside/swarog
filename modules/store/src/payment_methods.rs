//! The payment methods a customer may choose before paying: which are offered, the operator's switch per provider,
//! the method each provider session was opened for, and how each payment was made.

use opsapi::Error;
use storeapi::{PaymentMethod, PaymentOption, PAYMENT_METHOD_BLIK, PAYMENT_METHOD_CARD};

use crate::code_with_sets::SettingSaved;
use crate::service::{internal, Service};

/// The words have no `CHECK`, so a version that knows one more needs no change of the tables. A provider without
/// its row in `payment_method_choices` is off. `payment_session_methods.method` is null for a session without a
/// restriction. `payment_methods` holds only what a provider's verified answer said.
pub(crate) const PAYMENT_METHOD_TABLES_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store.payment_method_choices (
	provider   text        CONSTRAINT payment_method_choices_pkey PRIMARY KEY,
	is_on      boolean     NOT NULL,
	revision   bigint      NOT NULL DEFAULT 1,
	updated_by text        NOT NULL,
	updated_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS store.payment_session_methods (
	order_id   text        NOT NULL REFERENCES store.orders (id),
	provider   text        NOT NULL,
	session_id text        NOT NULL,
	method     text,
	created_at timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT payment_session_methods_pkey PRIMARY KEY (order_id, provider, session_id)
);

CREATE TABLE IF NOT EXISTS store.payment_methods (
	provider    text        NOT NULL,
	payment_ref text        NOT NULL,
	method      text        NOT NULL,
	created_at  timestamptz NOT NULL DEFAULT now(),
	CONSTRAINT payment_methods_pkey PRIMARY KEY (provider, payment_ref)
);
"#;

/// `p_expected` is 0 while the provider has no row.
pub(crate) const PAYMENT_METHOD_FUNCTIONS_DDL: &str = r#"
CREATE OR REPLACE FUNCTION store.save_payment_method_choice(
	p_provider text, p_expected bigint, p_on boolean, p_by text
) RETURNS TABLE (outcome text, current_revision bigint)
LANGUAGE plpgsql VOLATILE AS $fn$
DECLARE
	v_revision bigint;
BEGIN
	IF p_expected = 0 THEN
		INSERT INTO store.payment_method_choices AS c (provider, is_on, updated_by) VALUES (p_provider, p_on, p_by)
		ON CONFLICT ON CONSTRAINT payment_method_choices_pkey DO NOTHING
		RETURNING c.revision INTO v_revision;
	ELSE
		UPDATE store.payment_method_choices c
		   SET is_on = p_on, revision = c.revision + 1, updated_by = p_by, updated_at = now()
		 WHERE c.provider = p_provider AND c.revision = p_expected
		RETURNING c.revision INTO v_revision;
	END IF;
	IF v_revision IS NOT NULL THEN
		RETURN QUERY SELECT 'saved'::text, v_revision;
		RETURN;
	END IF;
	RETURN QUERY SELECT 'stale'::text,
		COALESCE((SELECT c.revision FROM store.payment_method_choices c WHERE c.provider = p_provider), 0);
END
$fn$;
"#;

const SAVE_SQL: &str = "SELECT outcome, current_revision FROM store.save_payment_method_choice($1, $2, $3, $4)";

const SWITCHED_ON_SQL: &str = "SELECT provider FROM store.payment_method_choices WHERE is_on AND provider = ANY ($1)";

/// A method a session can be restricted to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Card,
    Blik,
}

impl Method {
    pub fn word(self) -> &'static str {
        match self {
            Method::Card => PAYMENT_METHOD_CARD,
            Method::Blik => PAYMENT_METHOD_BLIK,
        }
    }

    pub fn of_word(word: &str) -> Option<Method> {
        [Method::Card, Method::Blik].into_iter().find(|m| m.word() == word)
    }

    /// The method with the orders it takes, as the listing tells it.
    pub(crate) fn terms(self) -> PaymentMethod {
        let (currency, min_total, max_total) = match self {
            Method::Card => (None, None, None),
            Method::Blik => (Some("PLN".to_owned()), Some(200), Some(99_999_999)),
        };
        PaymentMethod {
            method: self.word().to_owned(),
            currency,
            min_total,
            max_total,
        }
    }

    pub(crate) fn takes(self, currency: &str, total: i64) -> bool {
        let terms = self.terms();
        terms.currency.is_none_or(|c| c == currency)
            && terms.min_total.is_none_or(|min| total >= min)
            && terms.max_total.is_none_or(|max| total <= max)
    }
}

impl Service {
    /// The registered providers by name, each with its methods while its switch is on.
    pub(crate) async fn payment_options(&self) -> Result<Vec<PaymentOption>, Error> {
        let providers: Vec<_> = self
            .provider_names()
            .into_iter()
            .filter_map(|name| self.provider(&name).map(|p| (name, p.methods())))
            .collect();
        let restricting = providers.iter().filter(|(_, methods)| !methods.is_empty());
        let restricting: Vec<&str> = restricting.map(|(name, _)| name.as_str()).collect();
        let on: Vec<String> = if restricting.is_empty() {
            Vec::new()
        } else {
            sqlx::query_scalar(SWITCHED_ON_SQL)
                .bind(&restricting)
                .fetch_all(&self.pool)
                .await
                .map_err(internal)?
        };
        let option = |(provider, methods): (String, &[Method])| PaymentOption {
            methods: if on.contains(&provider) {
                methods.iter().map(|m| m.terms()).collect()
            } else {
                Vec::new()
            },
            provider,
        };
        Ok(providers.into_iter().map(option).collect())
    }

    /// Switches the choice of a method at the provider on or off if the switch is still at the revision `expected`,
    /// 0 for one never saved. A provider that is not set up or cannot restrict a session has no switch.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "no caller outside the tests until the admin saves the switch")
    )]
    pub(crate) async fn save_method_choice(
        &self,
        provider: &str,
        expected: u64,
        on: bool,
        operator: &str,
    ) -> Result<SettingSaved, Error> {
        if self.provider(provider).is_none_or(|p| p.methods().is_empty()) {
            return Err(Error::invalid(format!(
                "{provider:?} offers no choice of a payment method"
            )));
        }
        let expected = i64::try_from(expected).map_err(|_| Error::invalid("the revision is out of range"))?;
        let (outcome, revision): (String, i64) = sqlx::query_as(SAVE_SQL)
            .bind(provider)
            .bind(expected)
            .bind(on)
            .bind(operator)
            .fetch_one(&self.pool)
            .await
            .map_err(internal)?;
        let revision = revision.max(0) as u64;
        match outcome.as_str() {
            "saved" => Ok(SettingSaved::Saved(revision)),
            "stale" => Ok(SettingSaved::Stale(revision)),
            other => Err(internal(format!("unknown outcome of a saved switch {other:?}"))),
        }
    }
}

#[cfg(test)]
#[path = "payment_methods_tests.rs"]
mod tests;
