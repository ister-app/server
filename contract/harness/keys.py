"""An RSA key and signed tokens, with the standard library only.

The suite is its own identity provider: the stub publishes the public half, the tests sign with
the private half. That is what makes it possible to try the tokens a real provider never hands
out: expired, of another issuer, signed by somebody else, or without a role.
"""

import base64
import hashlib
import json
import pathlib
import random
import time

EXPONENT = 65537
# The DigestInfo of SHA-256 (RFC 8017, 9.2): what PKCS #1 v1.5 puts before the digest.
SHA256_PREFIX = bytes.fromhex("3031300d060960864801650304020105000420")


def _is_prime(n, rounds=40):
    for small in (2, 3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37):
        if n % small == 0:
            return n == small
    d, s = n - 1, 0
    while d % 2 == 0:
        d, s = d // 2, s + 1
    for _ in range(rounds):
        x = pow(random.randrange(2, n - 1), d, n)
        if x in (1, n - 1):
            continue
        for _ in range(s - 1):
            x = pow(x, 2, n)
            if x == n - 1:
                break
        else:
            return False
    return True


def _prime(bits):
    while True:
        n = random.getrandbits(bits) | (3 << (bits - 2)) | 1
        if n % EXPONENT != 1 and _is_prime(n):
            return n


def generate(kid):
    """Only ever a test key: the random numbers are not those of a real one."""
    p, q = _prime(1024), _prime(1024)
    return {"kid": kid, "n": p * q, "d": pow(EXPONENT, -1, (p - 1) * (q - 1))}


def load_or_create(path):
    path = pathlib.Path(path)
    if not path.exists():
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(generate("contract")))
    return json.loads(path.read_text())


def _b64(data):
    return base64.urlsafe_b64encode(data).rstrip(b"=").decode()


def jwks(key):
    size = (key["n"].bit_length() + 7) // 8
    return {"keys": [{"kty": "RSA", "use": "sig", "alg": "RS256", "kid": key["kid"],
                      "n": _b64(key["n"].to_bytes(size, "big")), "e": _b64(EXPONENT.to_bytes(3, "big"))}]}


def sign(key, claims):
    head = _b64(json.dumps({"alg": "RS256", "typ": "JWT", "kid": key["kid"]}).encode())
    signed = f"{head}.{_b64(json.dumps(claims).encode())}"
    size = (key["n"].bit_length() + 7) // 8
    digest = SHA256_PREFIX + hashlib.sha256(signed.encode()).digest()
    padded = b"\x00\x01" + b"\xff" * (size - len(digest) - 3) + b"\x00" + digest
    signature = pow(int.from_bytes(padded, "big"), key["d"], key["n"]).to_bytes(size, "big")
    return f"{signed}.{_b64(signature)}"


def token(key, issuer, subject, roles, lifetime=6 * 3600, **more):
    now = int(time.time())
    claims = {"iss": issuer, "sub": subject, "azp": "ister", "iat": now - 60 if lifetime > 0 else now + lifetime - 60,
              "exp": now + lifetime, "name": subject, "preferred_username": subject,
              "email": f"{subject}@example.test"}
    if roles is not None:
        claims["roles"] = roles
    return sign(key, claims | more)
