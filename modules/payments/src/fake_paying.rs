//! A payment on a page of the pretended provider, without a saved card: what the provider keeps of it and the page itself.
//!
//! - `fake_pages`: `state` is `open` or `ended`, and `payment_ref` the one payment a page can have, made when the person
//!   chooses to pay. The payment carries the mark of its page from the start, and no customer and no card. No email is kept.
//!
//! Locks are taken in the order key, page, payment.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use lifecycle::Ddl;
use serde::Deserialize;
use sqlx::PgPool;

use crate::border::{OpenedPage, PayPageRequest, PayPageState, ProviderError};
use crate::fake_page::{attr, button, closed, found, no_page, page, texts, Shown, GIVE_UP, HEADERS, PL};
use crate::pretended::{can_return_to, Payment, Pretended, PAGE_PREFIX};

const PAY: &str = "pay";
const PAY_LATER: &str = "pay_later";
const DECLINE: &str = "decline";

const TABLE_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS payments.fake_pages (
	ref         text        CONSTRAINT fake_pages_pkey PRIMARY KEY DEFAULT 'ppag_' || gen_random_uuid()::text,
	page_id     text        NOT NULL,
	amount      bigint      NOT NULL CHECK (amount > 0),
	currency    text        NOT NULL,
	title       text        NOT NULL,
	return_url  text        NOT NULL,
	language    text        NOT NULL,
	state       text        NOT NULL DEFAULT 'open',
	payment_ref text,
	expires_at  timestamptz NOT NULL,
	created_at  timestamptz NOT NULL DEFAULT now()
);
"#;

const FUNCTIONS_DDL: &str = r#"
CREATE OR REPLACE FUNCTION payments.fake_open_page(
	p_page text, p_amount bigint, p_currency text, p_title text, p_return_url text, p_language text, p_expires bigint
) RETURNS jsonb LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_key     text := 'page/' || p_page;
	v_request jsonb := jsonb_build_array(p_amount, p_currency, p_title, p_return_url, p_language, p_expires);
	v_answer  jsonb := payments.fake_answered(v_key, v_request);
BEGIN
	IF v_answer IS NOT NULL THEN
		RETURN v_answer;
	END IF;
	IF to_timestamp(p_expires) <= now() THEN
		RETURN jsonb_build_object('refused', 'the page would be over');
	END IF;
	INSERT INTO payments.fake_pages (page_id, amount, currency, title, return_url, language, expires_at)
	VALUES (p_page, p_amount, p_currency, p_title, p_return_url, p_language, to_timestamp(p_expires))
	RETURNING jsonb_build_object('ok', ref) INTO v_answer;
	RETURN payments.fake_remember(v_key, v_request, v_answer);
END
$$;

-- What the person sees of a page; NULL for one nobody knows.
CREATE OR REPLACE FUNCTION payments.fake_page_shown(p_ref text) RETURNS jsonb LANGUAGE sql STABLE AS $$
	SELECT jsonb_build_object('open', state = 'open' AND payment_ref IS NULL AND expires_at > now(), 'return_url', return_url,
	                          'language', language, 'title', title, 'amount', amount, 'currency', currency)
	  FROM payments.fake_pages WHERE ref = p_ref
$$;

-- The person pays, once; p_card decides how. As payments.fake_page_shown afterwards.
CREATE OR REPLACE FUNCTION payments.fake_pay_page(p_ref text, p_card text) RETURNS jsonb
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_page    payments.fake_pages;
	v_payment payments.fake_payments;
BEGIN
	SELECT * INTO v_page FROM payments.fake_pages
	 WHERE ref = p_ref AND state = 'open' AND payment_ref IS NULL AND expires_at > now() FOR UPDATE;
	IF FOUND THEN
		INSERT INTO payments.fake_payments (charge_id, customer_ref, method_ref, card, amount, currency, state)
		VALUES (v_page.page_id, '', '', p_card, v_page.amount, v_page.currency,
		        CASE WHEN p_card = 'pending_first' THEN 'pending' ELSE 'succeeded' END)
		RETURNING * INTO v_payment;
		UPDATE payments.fake_pages SET payment_ref = v_payment.ref WHERE ref = p_ref;
		PERFORM payments.fake_tell('charge', to_jsonb(v_payment));
	END IF;
	RETURN payments.fake_page_shown(p_ref);
END
$$;

-- How a page stands, after closing it when p_close and nobody is paying: "paid" has its payment.
CREATE OR REPLACE FUNCTION payments.fake_page_state(p_ref text, p_close boolean) RETURNS jsonb
LANGUAGE plpgsql VOLATILE AS $$
DECLARE
	v_page    payments.fake_pages;
	v_payment payments.fake_payments;
BEGIN
	SELECT * INTO v_page FROM payments.fake_pages WHERE ref = p_ref FOR UPDATE;
	IF NOT FOUND THEN
		RETURN jsonb_build_object('refused', 'no such page');
	END IF;
	IF v_page.payment_ref IS NOT NULL THEN
		PERFORM payments.fake_decide(v_page.payment_ref);
		SELECT * INTO v_payment FROM payments.fake_payments WHERE ref = v_page.payment_ref;
		RETURN jsonb_build_object('ok', CASE WHEN v_payment.state = 'succeeded'
			THEN jsonb_build_object('paid', to_jsonb(v_payment)) ELSE to_jsonb('open'::text) END);
	END IF;
	IF p_close OR v_page.expires_at <= now() THEN
		UPDATE payments.fake_pages SET state = 'ended' WHERE ref = p_ref RETURNING * INTO v_page;
	END IF;
	RETURN jsonb_build_object('ok', v_page.state);
END
$$;
"#;

pub(crate) fn with_table(ddl: Ddl) -> Ddl {
    ddl.sql(TABLE_DDL).sql(FUNCTIONS_DDL)
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Stands {
    Open,
    Ended,
    Paid(Payment),
}

impl Pretended {
    pub(crate) async fn open_pay_page(&self, request: &PayPageRequest) -> Result<OpenedPage, ProviderError> {
        if !can_return_to(&request.return_url) {
            return Err(ProviderError::Refused(
                "the return address is no http(s) address".into(),
            ));
        }
        let opened = sqlx::query_scalar("SELECT payments.fake_open_page($1, $2, $3, $4, $5, $6, $7)::text")
            .bind(&request.page_id)
            .bind(request.amount)
            .bind(&request.currency)
            .bind(&request.title)
            .bind(&request.return_url)
            .bind(&request.language)
            .bind(request.expires_at);
        let page_ref: String = self.request(opened).await?;
        Ok(OpenedPage {
            url: format!("{PAGE_PREFIX}/{page_ref}"),
            page_ref,
        })
    }

    pub(crate) async fn pay_page_state(&self, page_ref: &str, close: bool) -> Result<PayPageState, ProviderError> {
        let asked = sqlx::query_scalar("SELECT payments.fake_page_state($1, $2)::text")
            .bind(page_ref)
            .bind(close);
        Ok(match self.request(asked).await? {
            Stands::Open => PayPageState::Open,
            Stands::Ended => PayPageState::Ended,
            Stands::Paid(payment) => PayPageState::Paid(payment.into()),
        })
    }
}

struct Texts {
    choose: &'static str,
    pay: &'static str,
    pay_later: &'static str,
    decline: &'static str,
    declined: &'static str,
}

const EN_PAYING: Texts = Texts {
    choose: "Choose what happens to this payment:",
    pay: "Pay",
    pay_later: "Pay, undecided for half a minute",
    decline: "Let the bank decline the payment",
    declined: "The bank declined the payment. Nothing was taken; you can try again.",
};

const PL_PAYING: Texts = Texts {
    choose: "Wybierz, co się stanie z tą płatnością:",
    pay: "Zapłać",
    pay_later: "Zapłać, przez pół minuty bez rozstrzygnięcia",
    decline: "Niech bank odrzuci płatność",
    declined: "Bank odrzucił płatność. Nic nie zostało pobrane; możesz spróbować ponownie.",
};

fn form(shown: &Shown, declined: bool) -> Response {
    let frame = texts(&shown.language);
    let t = if frame.lang == PL.lang { &PL_PAYING } else { &EN_PAYING };
    let declined = if declined {
        format!("<p role=\"alert\">{}</p>", t.declined)
    } else {
        String::new()
    };
    let content = format!(
        "{declined}<p><strong>{}</strong><br>{}.{:02} {}</p><p>{}</p><form method=\"post\">{}{}<hr>{}{}</form>",
        attr(&shown.title),
        shown.amount / 100,
        shown.amount % 100,
        attr(&shown.currency),
        t.choose,
        button(PAY, t.pay),
        button(PAY_LATER, t.pay_later),
        button(DECLINE, t.decline),
        button(GIVE_UP, frame.give_up),
    );
    page(StatusCode::OK, frame, &content)
}

fn answered(answer: Result<Option<String>, sqlx::Error>, then: impl FnOnce(Shown) -> Response) -> Response {
    match found(answer) {
        Ok(shown) => then(shown),
        Err(answer) => *answer,
    }
}

async fn look(pool: &PgPool, page_ref: &str) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT payments.fake_page_shown($1)::text")
        .bind(page_ref)
        .fetch_one(pool)
        .await
}

pub(crate) async fn show(pool: &PgPool, page_ref: &str) -> Response {
    answered(look(pool, page_ref).await, |shown| match shown.open {
        true => form(&shown, false),
        false => closed(&shown),
    })
}

/// Paying and giving up lead back; a declined payment leaves the page open.
pub(crate) async fn choose(pool: &PgPool, page_ref: &str, choice: &str) -> Response {
    let card = match choice {
        PAY => Some("good"),
        PAY_LATER => Some("pending_first"),
        DECLINE | GIVE_UP => None,
        _ => return (StatusCode::BAD_REQUEST, "no such choice").into_response(),
    };
    let answer = match card {
        Some(card) => {
            sqlx::query_scalar("SELECT payments.fake_pay_page($1, $2)::text")
                .bind(page_ref)
                .bind(card)
                .fetch_one(pool)
                .await
        }
        None => look(pool, page_ref).await,
    };
    answered(answer, |shown| match (&shown.return_url, choice) {
        (_, DECLINE) if shown.open => form(&shown, true),
        (_, DECLINE) => closed(&shown),
        (Some(url), _) => (HEADERS, Redirect::to(url)).into_response(),
        (None, _) => no_page(),
    })
}

pub(crate) fn is_reference(page_ref: &str) -> bool {
    let id = page_ref.strip_prefix("ppag_").unwrap_or_default();
    crate::methods::is_uuid(id)
}

#[cfg(test)]
#[path = "fake_paying_tests.rs"]
mod tests;
