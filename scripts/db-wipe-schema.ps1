# db-wipe-schema.ps1 -- drop one or more local dev module schemas in the
# `gamebackend` Postgres database on localhost (wipe-as-migration workflow).
# PowerShell 5.1 compatible.
#
# Usage:
#   powershell -NoProfile -File scripts/db-wipe-schema.ps1 accounts
#   powershell -NoProfile -File scripts/db-wipe-schema.ps1 review lorehub

param(
    [Parameter(Mandatory = $true, Position = 0, ValueFromRemainingArguments = $true)]
    [string[]]$Schemas
)

$ErrorActionPreference = 'Stop'

function Find-Psql {
    $cmd = Get-Command psql -ErrorAction SilentlyContinue
    if ($cmd) {
        return $cmd.Source
    }
    foreach ($ver in 19, 18, 17, 16, 15) {
        $candidate = "$env:ProgramFiles\PostgreSQL\$ver\bin\psql.exe"
        if (Test-Path $candidate) {
            return $candidate
        }
    }
    throw "psql.exe not found on PATH or under '$env:ProgramFiles\PostgreSQL\<ver>\bin'."
}

$forbidden = @('public', 'information_schema')
foreach ($s in $Schemas) {
    if ($s -notmatch '^[a-z][a-z0-9_]*$' -or $forbidden -contains $s -or $s.StartsWith('pg_')) {
        throw "Refusing invalid or protected schema name: '$s'"
    }
}

$psql = Find-Psql
$prevPw = $env:PGPASSWORD
$env:PGPASSWORD = 'gamebackend'
try {
    foreach ($s in $Schemas) {
        & $psql -v ON_ERROR_STOP=1 -U gamebackend -h localhost -p 5432 -d gamebackend -c "DROP SCHEMA IF EXISTS $s CASCADE;"
        if ($LASTEXITCODE -ne 0) {
            exit $LASTEXITCODE
        }
    }
} finally {
    if ($null -eq $prevPw) {
        Remove-Item Env:PGPASSWORD -ErrorAction SilentlyContinue
    } else {
        $env:PGPASSWORD = $prevPw
    }
}
