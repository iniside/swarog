#!/usr/bin/env bash
# install.sh -- create (or password-reset) a GameOps admin login for the hardened admin
# portal. Thin no-echo-prompt wrapper over `adminctl create-user` (tools/adminctl): the
# CLI never accepts a password on argv, so this script prompts for it silently (or reads
# ADMINCTL_PASSWORD) and pipes it in over stdin. Paired with install.ps1 (Windows).
#
# Usage:
#   ./install.sh <username>          # prompt for the password (no echo)
#   ADMINCTL_PASSWORD=... ./install.sh <username>   # non-interactive (CI/scripted)
#
# Connection: DATABASE_URL (default local dev DSN, same as the services). The admin
# schema is created on the fly if this is a fresh database.
set -euo pipefail
cd "$(dirname "$0")"

USERNAME="${1:-}"
if [ -z "$USERNAME" ]; then
    echo "usage: ./install.sh <username>" >&2
    echo "  creates (or resets the password of) an admin portal login." >&2
    exit 1
fi

# Password: ADMINCTL_PASSWORD wins (non-interactive); otherwise prompt twice, no echo.
if [ -n "${ADMINCTL_PASSWORD:-}" ]; then
    PASSWORD="$ADMINCTL_PASSWORD"
else
    read -r -s -p "Password for admin user '$USERNAME': " PASSWORD
    echo
    read -r -s -p "Confirm password: " PASSWORD_CONFIRM
    echo
    if [ "$PASSWORD" != "$PASSWORD_CONFIRM" ]; then
        echo "error: passwords do not match" >&2
        exit 1
    fi
fi
if [ -z "$PASSWORD" ]; then
    echo "error: password must not be empty" >&2
    exit 1
fi

# Pipe the password over stdin -- never on argv, never in the process table.
printf '%s\n' "$PASSWORD" | cargo run -q -p adminctl -- create-user "$USERNAME" --role admin --password-stdin

cat <<EOF

Admin user '$USERNAME' is ready. Next steps for a public deployment:
  - TLS_MODE=acme ACME_DOMAINS=admin.example.com ACME_CONTACT=you@example.com
      (or TLS_MODE=files TLS_CERT_PATH=... TLS_KEY_PATH=...) on cmd/gateway-svc.
      The client QUIC port (9100/udp) serves the same certificate; behind a TLS-terminating
      proxy set CLIENT_TLS_CERT_PATH and CLIENT_TLS_KEY_PATH instead.
  - ADMIN_HTTP_ADDR=0.0.0.0:8085   (bind the admin process publicly / behind the proxy).
  - TRUSTED_PROXY_CIDRS=<proxy-hop-cidr>   so the login lockout sees the real client IP,
      not the gateway. Required whenever admin runs behind a reverse proxy.
  - ACCOUNTS_SIGNING_KEK=<openssl rand -base64 32>   on the process hosting accounts: the key
      that seals its token-signing keys. Keep it; a changed KEK refuses boot until
      accounts.signing_keys is dropped, which invalidates every issued token.
  - WEBHOOKS_SECRETS_KEK=<openssl rand -base64 32>   on the process hosting webhooks: the key that
      seals webhook subscription secrets. Keep it; a changed KEK strands the stored secrets.
      WEBHOOKS_OUTBOUND_ALLOWLIST (optional, unset = empty) names the private addresses a URL may reach.
  - STORE_SECRETS_KEK=<openssl rand -base64 32>   on the process hosting store: the key that
      seals the payment-provider secrets. Keep it; a changed KEK strands the stored secrets.
      Unset, no payment provider is registered. STORE_RETURN_ORIGINS lists the storefront origins a return_url may use.
      STORE_SMALLEST_PAYABLE (optional, unset = 200) is the smallest total, in minor units, an order with a promo code may have.
  - SHIPPING_SHOP_BASE_URL=https://<your-shop>/   on the process hosting shipping (optional): the shop's public
      address. Set, customers get mail when an order is paid, shipped, delivered or refunded, and when a return is
      accepted, rejected or refunded; unset, none.
      SHIPPING_SHOP_MAILS_PER_HOUR (optional, unset = 100) limits these mails.
  - SHIPPING_RETURN_DAYS=30   on the process hosting shipping (optional, unset = 30): how many days after the
      delivery a customer can ask for a return.
  - SHIPPING_POINTS_PROVIDER=fake   on the process hosting shipping (optional, unset = no parcel lockers): where
      parcel lockers come from. fake has invented ones, for trying the shop out only.
  - SHIPPING_CARRIER_PROVIDER=fake   on the process hosting shipping (optional, unset = no parcel is followed): the
      carrier asked about parcels. fake is a pretended one, for trying the shop out only: it marks real orders as
      delivered. SHIPPING_FAKE_CARRIER_STEP_SECONDS (optional, unset = 30) is the time between two steps of a parcel, 0 = none by itself.
  - WISHES_SHOP_BASE_URL=https://<your-shop>/   on the process hosting wishes (optional): the shop's public
      address. Set, customers can ask for a mail when a product is available again or its price drops; unset, they cannot.
      WISHES_ALERT_READ_SECONDS (optional, unset = 300) is the time between two reads of a product somebody
      waits for, WISHES_ALERT_DAYS (optional, unset = 365) how long an alert waits.
      WISHES_ALERT_MAILS=off holds these mails back, WISHES_ALERT_MAILS_PER_HOUR (optional, unset = 100) limits them.
  - COMPANIES_SHOP_BASE_URL=https://<your-shop>/   on the process hosting companies (optional): the shop's public
      address. Set, the managers of a company can invite people by email, and mails tell of orders that need approval.
      COMPANIES_INVITATION_MAILS_PER_HOUR and COMPANIES_APPROVAL_MAILS_PER_HOUR (optional, unset = 100) limit them.
  - SUBSCRIPTIONS_SHOP_BASE_URL=https://<your-shop>/   on the process hosting subscriptions (optional): the shop's public
      address, where the links of the mails about subscriptions lead. Unset, nobody can subscribe to a product and no
      delivery of a subscription is charged. SUBSCRIPTIONS_MAILS_PER_HOUR (optional, unset = 100) limits these mails.
  - GIFTCARDS_SHOP_BASE_URL=https://<your-shop>/   on the process hosting giftcards (optional): the shop's public address,
      where the link of a mail with a gift card leads. Unset, the admin can issue cards but not send one by mail.
  - PAYMENTS_SECRETS_KEK=<openssl rand -base64 32>   on the process hosting payments (optional): the key that
      seals the secrets of the providers for saved payment methods. Keep it; a changed KEK strands the stored secrets.
      Unset, none can be set up there. The checkout of the shop does not use it.
  - ERP_SECRETS_KEK=<openssl rand -base64 32>   on the process hosting erp when ERP_PROVIDER=odoo, with
      ERP_ODOO_URL, ERP_ODOO_DATABASE and (for a private Odoo address) ERP_OUTBOUND_ALLOWLIST.
      Keep the KEK; a changed one strands the stored Odoo key.
  - ACCOUNTS_OIDC_ISSUER=https://<your-domain>/accounts/oidc   (the public issuer URL).
  - LORE_LOGIN_AUDIENCE=lore-cli   on the process hosting lore: the audience of the Lore CLI
      login client's tokens. Required; unset refuses boot.
  - Log in at https://<your-domain>/admin with the credentials you just set.
EOF
