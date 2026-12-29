//! The page of the pretended provider a person saves a card on. It asks for no card data: a button is a card, and
//! each behaves in one way later. The reference in its address is the only thing that opens it. A page to pay on is served at the
//! same place (`fake_paying`).

use axum::extract::{Path, State};
use axum::http::{header, HeaderName, StatusCode};
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::routing::get;
use axum::{Form, Router};
use serde::Deserialize;
use sqlx::PgPool;

use crate::fake_paying;
use crate::pretended::{Card, PAGE_PREFIX};

const DECLINE: &str = "refuse_saving";
pub(crate) const GIVE_UP: &str = "give_up";

/// The page can do nothing but post its form and show its own style.
pub(crate) const HEADERS: [(HeaderName, &str); 3] = [
    (header::CACHE_CONTROL, "no-store"),
    (header::REFERRER_POLICY, "no-referrer"),
    (
        header::CONTENT_SECURITY_POLICY,
        "default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; frame-ancestors 'none'",
    ),
];

pub(crate) struct Texts {
    pub(crate) lang: &'static str,
    title: &'static str,
    pretended: &'static str,
    choose: &'static str,
    /// In the order of [`Card::ALL`].
    cards: [&'static str; 6],
    decline: &'static str,
    pub(crate) give_up: &'static str,
    closed: &'static str,
    back: &'static str,
}

const EN: Texts = Texts {
    lang: "en",
    title: "Pretended payment provider",
    pretended: "This page only pretends. No card is real, no bank is asked and no money moves. It never asks for a \
                card number: do not enter one anywhere here.",
    choose: "Choose the card to save, by how it will behave later:",
    cards: [
        "Always pays",
        "Always declined by the bank",
        "Always needs you to confirm the payment",
        "Stays undecided for half a minute, then pays",
        "Pays, but the answer is lost",
        "Does not pay, the request is lost",
    ],
    decline: "Let the bank refuse to save the card",
    give_up: "Give up and go back",
    closed: "This page is closed. Nothing more can be done on it.",
    back: "Go back",
};

pub(crate) const PL: Texts = Texts {
    lang: "pl",
    title: "Udawany operator płatności",
    pretended: "Ta strona tylko udaje. Żadna karta nie jest prawdziwa, żaden bank nie jest pytany i żadne pieniądze \
                nie są pobierane. Strona nigdy nie prosi o numer karty: nie podawaj go tutaj.",
    choose: "Wybierz kartę do zapisania według tego, jak będzie się później zachowywać:",
    cards: [
        "Zawsze płaci",
        "Bank zawsze odmawia",
        "Zawsze wymaga potwierdzenia płatności przez Ciebie",
        "Przez pół minuty bez rozstrzygnięcia, potem płaci",
        "Płaci, ale odpowiedź ginie",
        "Nie płaci, żądanie ginie",
    ],
    decline: "Niech bank odmówi zapisania karty",
    give_up: "Zrezygnuj i wróć",
    closed: "Ta strona jest zamknięta. Nic więcej nie można na niej zrobić.",
    back: "Wróć",
};

#[derive(Deserialize)]
pub(crate) struct Shown {
    pub(crate) open: bool,
    pub(crate) return_url: Option<String>,
    pub(crate) language: String,
    /// What is paid for and how much, on a page to pay on.
    #[serde(default)]
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) amount: i64,
    #[serde(default)]
    pub(crate) currency: String,
}

#[derive(Deserialize)]
struct Choice {
    choice: String,
}

pub(crate) fn texts(language: &str) -> &'static Texts {
    if language == PL.lang {
        &PL
    } else {
        &EN
    }
}

pub(crate) fn attr(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub(crate) fn page(status: StatusCode, t: &Texts, content: &str) -> Response {
    let html = format!(
        "<!doctype html><html lang=\"{}\"><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>{title}</title>\
         <style>body{{font:16px/1.5 system-ui,sans-serif;max-width:32rem;margin:2rem auto;padding:0 1rem}}\
         .note{{border:2px solid #b45309;background:#fffbeb;color:#451a03;padding:.75rem}}\
         button{{display:block;width:100%;margin:.5rem 0;padding:.75rem;font:inherit;text-align:left}}</style>\
         <main><h1>{title}</h1><p class=\"note\">{}</p>{content}</main></html>",
        t.lang,
        t.pretended,
        title = t.title,
    );
    (status, HEADERS, Html(html)).into_response()
}

pub(crate) fn button(value: &str, text: &str) -> String {
    format!("<button name=\"choice\" value=\"{value}\">{text}</button>")
}

fn form(t: &Texts) -> String {
    let cards: String = Card::ALL
        .iter()
        .zip(t.cards)
        .map(|(card, text)| button(card.word(), &format!("{text} (•••• {})", card.last_four())))
        .collect();
    format!(
        "<p>{}</p><form method=\"post\">{cards}<hr>{}{}</form>",
        t.choose,
        button(DECLINE, t.decline),
        button(GIVE_UP, t.give_up),
    )
}

pub(crate) fn closed(shown: &Shown) -> Response {
    let t = texts(&shown.language);
    let back = shown.return_url.as_deref();
    let back = back.map(|url| format!("<p><a href=\"{}\">{}</a></p>", attr(url), t.back));
    page(
        StatusCode::OK,
        t,
        &format!("<p>{}</p>{}", t.closed, back.unwrap_or_default()),
    )
}

/// What a question about a page found; an answer to send when it found none.
pub(crate) fn found(answer: Result<Option<String>, sqlx::Error>) -> Result<Shown, Box<Response>> {
    let failed = |e: &dyn std::fmt::Display| {
        tracing::error!(error = %e, "payments: the page of the pretended provider failed");
        Box::new((StatusCode::SERVICE_UNAVAILABLE, "not available, try again").into_response())
    };
    let text = answer.map_err(|e| failed(&e))?;
    let text = text.ok_or_else(|| Box::new(no_page()))?;
    serde_json::from_str(&text).map_err(|e| failed(&e))
}

pub(crate) fn no_page() -> Response {
    let both = format!(
        "<p lang=\"en\">{}</p><p lang=\"pl\">{} {}</p>",
        EN.closed, PL.pretended, PL.closed
    );
    page(StatusCode::NOT_FOUND, &EN, &both)
}

/// Whether the address can name a saving at all; anything else is no question for the database, which refuses a NUL.
fn is_reference(saving: &str) -> bool {
    let id = saving.strip_prefix("psav_").unwrap_or_default();
    id.len() == 36 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
}

async fn show(State(pool): State<PgPool>, Path(saving): Path<String>) -> Response {
    if fake_paying::is_reference(&saving) {
        return fake_paying::show(&pool, &saving).await;
    }
    if !is_reference(&saving) {
        return no_page();
    }
    let answer = sqlx::query_scalar(
        "SELECT jsonb_build_object('open', state = 'open' AND expires_at > now(), 'return_url', return_url, \
                'language', language)::text FROM payments.fake_savings WHERE ref = $1",
    )
    .bind(saving)
    .fetch_optional(&pool)
    .await;
    match found(answer) {
        Ok(shown) if shown.open => {
            let t = texts(&shown.language);
            page(StatusCode::OK, t, &form(t))
        }
        Ok(shown) => closed(&shown),
        Err(answer) => *answer,
    }
}

async fn choose(State(pool): State<PgPool>, Path(saving): Path<String>, Form(made): Form<Choice>) -> Response {
    if fake_paying::is_reference(&saving) {
        return fake_paying::choose(&pool, &saving, &made.choice).await;
    }
    if !is_reference(&saving) {
        return no_page();
    }
    let card = Card::ALL
        .iter()
        .map(|card| card.word())
        .find(|word| *word == made.choice);
    let end = match (card, made.choice.as_str()) {
        (Some(_), _) => "saved",
        (None, DECLINE) => "declined",
        (None, GIVE_UP) => "ended",
        _ => return (StatusCode::BAD_REQUEST, "no such choice").into_response(),
    };
    let answer = sqlx::query_scalar("SELECT payments.fake_finish_saving($1, $2, $3)::text")
        .bind(saving)
        .bind(end)
        .bind(card)
        .fetch_one(&pool)
        .await;
    match found(answer) {
        Ok(Shown {
            return_url: Some(url), ..
        }) => (HEADERS, Redirect::to(&url)).into_response(),
        Ok(shown) => closed(&shown),
        Err(answer) => *answer,
    }
}

pub(crate) fn router(pool: PgPool) -> Router {
    Router::new()
        .route(&format!("{PAGE_PREFIX}/{{saving}}"), get(show).post(choose))
        .with_state(pool)
}

#[cfg(test)]
#[path = "fake_page_tests.rs"]
pub(crate) mod tests;
