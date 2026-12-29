# install.ps1 -- create (or password-reset) a GameOps admin login for the hardened admin
# portal. Thin no-echo-prompt wrapper over `adminctl create-user` (tools/adminctl): the
# CLI never accepts a password on argv, so this script prompts for it silently (or reads
# ADMINCTL_PASSWORD) and pipes it in over stdin. Paired with install.sh (bash).
# PowerShell 5.1 compatible: ASCII only, no em-dashes.
#
# Usage:
#   .\install.ps1 <username>          # prompt for the password (no echo)
#   $env:ADMINCTL_PASSWORD='...'; .\install.ps1 <username>   # non-interactive
#
# Connection: DATABASE_URL (default local dev DSN, same as the services). The admin
# schema is created on the fly if this is a fresh database.
[CmdletBinding()]
param(
    [Parameter(Position = 0)]
    [string]$Username
)

$ErrorActionPreference = 'Stop'
Set-Location -Path $PSScriptRoot

if ([string]::IsNullOrWhiteSpace($Username)) {
    Write-Host "usage: .\install.ps1 <username>"
    Write-Host "  creates (or resets the password of) an admin portal login."
    exit 1
}

# Password: ADMINCTL_PASSWORD wins (non-interactive); otherwise prompt twice, no echo.
if (-not [string]::IsNullOrEmpty($env:ADMINCTL_PASSWORD)) {
    $Password = $env:ADMINCTL_PASSWORD
} else {
    $secure = Read-Host -AsSecureString -Prompt "Password for admin user '$Username'"
    $confirm = Read-Host -AsSecureString -Prompt "Confirm password"
    $bstr1 = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($secure)
    $bstr2 = [Runtime.InteropServices.Marshal]::SecureStringToBSTR($confirm)
    try {
        $Password = [Runtime.InteropServices.Marshal]::PtrToStringBSTR($bstr1)
        $confirmPlain = [Runtime.InteropServices.Marshal]::PtrToStringBSTR($bstr2)
    } finally {
        [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($bstr1)
        [Runtime.InteropServices.Marshal]::ZeroFreeBSTR($bstr2)
    }
    if ($Password -ne $confirmPlain) {
        Write-Host "error: passwords do not match"
        exit 1
    }
}
if ([string]::IsNullOrEmpty($Password)) {
    Write-Host "error: password must not be empty"
    exit 1
}

# Pipe the password over stdin -- never on argv, never in the process table.
$Password | cargo run -q -p adminctl -- create-user $Username --role admin --password-stdin
if ($LASTEXITCODE -ne 0) {
    exit $LASTEXITCODE
}

Write-Host ""
Write-Host "Admin user '$Username' is ready. Next steps for a public deployment:"
Write-Host "  - TLS_MODE=acme ACME_DOMAINS=admin.example.com ACME_CONTACT=you@example.com"
Write-Host "      (or TLS_MODE=files TLS_CERT_PATH=... TLS_KEY_PATH=...) on cmd/gateway-svc."
Write-Host "      The client QUIC port (9100/udp) serves the same certificate; behind a TLS-terminating"
Write-Host "      proxy set CLIENT_TLS_CERT_PATH and CLIENT_TLS_KEY_PATH instead."
Write-Host "  - ADMIN_HTTP_ADDR=0.0.0.0:8085   (bind the admin process publicly / behind the proxy)."
Write-Host "  - TRUSTED_PROXY_CIDRS=<proxy-hop-cidr>   so the login lockout sees the real client IP,"
Write-Host "      not the gateway. Required whenever admin runs behind a reverse proxy."
Write-Host "  - ACCOUNTS_SIGNING_KEK=<openssl rand -base64 32>   on the process hosting accounts: the key"
Write-Host "      that seals its token-signing keys. Keep it; a changed KEK refuses boot until"
Write-Host "      accounts.signing_keys is dropped, which invalidates every issued token."
Write-Host "  - WEBHOOKS_SECRETS_KEK=<openssl rand -base64 32>   on the process hosting webhooks: the key that"
Write-Host "      seals webhook subscription secrets. Keep it; a changed KEK strands the stored secrets."
Write-Host "      WEBHOOKS_OUTBOUND_ALLOWLIST (optional, unset = empty) names the private addresses a URL may reach."
Write-Host "  - STORE_SECRETS_KEK=<openssl rand -base64 32>   on the process hosting store: the key that"
Write-Host "      seals the payment-provider secrets. Keep it; a changed KEK strands the stored secrets."
Write-Host "      Unset, no payment provider is registered. STORE_RETURN_ORIGINS lists the storefront origins a return_url may use."
Write-Host "      STORE_SMALLEST_PAYABLE (optional, unset = 200) is the smallest total, in minor units, an order with a promo code may have."
Write-Host "  - SHIPPING_SHOP_BASE_URL=https://<your-shop>/   on the process hosting shipping (optional): the shop's public"
Write-Host "      address. Set, customers get mail when an order is paid, shipped, delivered or refunded, and when a return is"
Write-Host "      accepted, rejected or refunded; unset, none."
Write-Host "      SHIPPING_SHOP_MAILS_PER_HOUR (optional, unset = 100) limits these mails."
Write-Host "  - SHIPPING_RETURN_DAYS=30   on the process hosting shipping (optional, unset = 30): how many days after the"
Write-Host "      delivery a customer can ask for a return."
Write-Host "  - SHIPPING_POINTS_PROVIDER=fake   on the process hosting shipping (optional, unset = no parcel lockers): where"
Write-Host "      parcel lockers come from. fake has invented ones, for trying the shop out only."
Write-Host "  - SHIPPING_CARRIER_PROVIDER=fake   on the process hosting shipping (optional, unset = no parcel is followed): the"
Write-Host "      carrier asked about parcels. fake is a pretended one, for trying the shop out only: it marks real orders as"
Write-Host "      delivered. SHIPPING_FAKE_CARRIER_STEP_SECONDS (optional, unset = 30) is the time between two steps of a parcel, 0 = none by itself."
Write-Host "  - WISHES_SHOP_BASE_URL=https://<your-shop>/   on the process hosting wishes (optional): the shop's public"
Write-Host "      address. Set, customers can ask for a mail when a product is available again or its price drops; unset, they cannot."
Write-Host "      WISHES_ALERT_READ_SECONDS (optional, unset = 300) is the time between two reads of a product somebody"
Write-Host "      waits for, WISHES_ALERT_DAYS (optional, unset = 365) how long an alert waits."
Write-Host "      WISHES_ALERT_MAILS=off holds these mails back, WISHES_ALERT_MAILS_PER_HOUR (optional, unset = 100) limits them."
Write-Host "  - COMPANIES_SHOP_BASE_URL=https://<your-shop>/   on the process hosting companies (optional): the shop's public"
Write-Host "      address. Set, the managers of a company can invite people by email, and mails tell of orders that need approval."
Write-Host "      COMPANIES_INVITATION_MAILS_PER_HOUR and COMPANIES_APPROVAL_MAILS_PER_HOUR (optional, unset = 100) limit them."
Write-Host "  - SUBSCRIPTIONS_SHOP_BASE_URL=https://<your-shop>/   on the process hosting subscriptions (optional): the shop's public"
Write-Host "      address, where the links of the mails about subscriptions lead. Unset, nobody can subscribe to a product and no"
Write-Host "      delivery of a subscription is charged. SUBSCRIPTIONS_MAILS_PER_HOUR (optional, unset = 100) limits these mails."
Write-Host "  - GIFTCARDS_SHOP_BASE_URL=https://<your-shop>/   on the process hosting giftcards (optional): the shop's public address,"
Write-Host "      where the link of a mail with a gift card leads. Unset, the admin can issue cards but not send one by mail."
Write-Host "  - PAYMENTS_SECRETS_KEK=<openssl rand -base64 32>   on the process hosting payments (optional): the key that"
Write-Host "      seals the secrets of the providers for saved payment methods. Keep it; a changed KEK strands the stored secrets."
Write-Host "      Unset, none can be set up there. The checkout of the shop does not use it."
Write-Host "  - ERP_SECRETS_KEK=<openssl rand -base64 32>   on the process hosting erp when ERP_PROVIDER=odoo, with"
Write-Host "      ERP_ODOO_URL, ERP_ODOO_DATABASE and (for a private Odoo address) ERP_OUTBOUND_ALLOWLIST."
Write-Host "      Keep the KEK; a changed one strands the stored Odoo key."
Write-Host "  - ACCOUNTS_OIDC_ISSUER=https://<your-domain>/accounts/oidc   (the public issuer URL)."
Write-Host "  - LORE_LOGIN_AUDIENCE=lore-cli   on the process hosting lore: the audience of the Lore CLI"
Write-Host "      login client's tokens. Required; unset refuses boot."
Write-Host "  - Log in at https://<your-domain>/admin with the credentials you just set."
