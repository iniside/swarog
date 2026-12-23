// The OIDC issuer loreserver.sh runs beside its loreserver: a fresh key per run, the discovery
// document, the key set, the test's two tokens written to files, and more on demand:
// GET /mint?sub=<person>&permission=<a,b>&resource=<repository id or *>.
// Usage: node issuer.mjs <port> <directory for the token files>
import http from 'node:http';
import crypto from 'node:crypto';
import fs from 'node:fs';
import path from 'node:path';

const [port, out] = [Number(process.argv[2]), process.argv[3]];
const issuer = `http://host.docker.internal:${port}`;
const { publicKey, privateKey } = crypto.generateKeyPairSync('rsa', { modulusLength: 2048 });
const jwk = { ...publicKey.export({ format: 'jwk' }), kid: 'live', alg: 'RS256', use: 'sig' };
const part = (value) => Buffer.from(JSON.stringify(value)).toString('base64url');

function mint(sub, permission, resource = '*') {
  const iat = Math.floor(Date.now() / 1000);
  const claims = { iss: issuer, sub, aud: ['lore'], iat, exp: iat + 3600, name: sub, preferred_username: sub };
  claims.jti = crypto.randomUUID();
  claims.resources = [{ resource_id: `urc-${resource}`, permission }];
  const signed = `${part({ alg: 'RS256', typ: 'at+jwt', kid: 'live' })}.${part(claims)}`;
  return `${signed}.${crypto.sign('RSA-SHA256', Buffer.from(signed), privateKey).toString('base64url')}`;
}

const discovery = {
  issuer,
  jwks_uri: `${issuer}/jwks`,
  token_endpoint: `${issuer}/token`,
  authorization_endpoint: `${issuer}/authorize`,
  response_types_supported: ['code'],
  subject_types_supported: ['public'],
  id_token_signing_alg_values_supported: ['RS256'],
};

http
  .createServer((request, response) => {
    // Not on the discovery document: a way for the test to get more tokens.
    const asked = new URL(request.url, issuer);
    if (asked.pathname === '/mint') {
      const query = asked.searchParams;
      response.end(`${mint(query.get('sub'), query.get('permission').split(','), query.get('resource'))}\n`);
      return;
    }
    const body = request.url.includes('openid-configuration')
      ? discovery
      : request.url === '/jwks'
        ? { keys: [jwk] }
        : null;
    response.statusCode = body ? 200 : 404;
    response.setHeader('content-type', 'application/json');
    response.end(JSON.stringify(body ?? {}));
  })
  .listen(port, () => {
    fs.writeFileSync(path.join(out, 'admin'), mint('admin', ['read', 'write', 'admin', 'create-repo']));
    fs.writeFileSync(path.join(out, 'reader'), mint('reader', ['read']));
  });
