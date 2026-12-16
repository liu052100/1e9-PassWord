"""用固定假数据独立复算 §11.2、§11.3。运行 python share_v1.py 输出 share_v1.json 的内容。"""

import hmac
import json
from datetime import datetime, timezone
from hashlib import sha256
from struct import pack
from uuid import UUID

from cryptography.hazmat.primitives import hashes
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives.asymmetric.x25519 import X25519PrivateKey
from cryptography.hazmat.primitives.kdf.hkdf import HKDF


def text(value):
    raw = value.encode("utf-8")
    return pack(">I", len(raw)) + raw


inv = UUID("11111111-1111-4111-8111-111111111111").bytes
account = UUID("22334455-6677-4899-aabb-ccddeeff0011").bytes
group = UUID("33445566-7788-49aa-bbcc-ddeeff001122").bytes
member = UUID("44556677-8899-4abb-8cdd-eeff00112233").bytes
expires = int(datetime(2026, 12, 16, 8, tzinfo=timezone.utc).timestamp())
secret, nonce = bytes(range(32)), bytes(range(32, 64))
owner = Ed25519PrivateKey.from_private_bytes(bytes([1]) * 32)
enc_key = X25519PrivateKey.from_private_bytes(bytes([2]) * 32)
sign_key = Ed25519PrivateKey.from_private_bytes(bytes([3]) * 32)
token_hash = sha256(bytes([4]) * 32).digest()
commitment = sha256(b"1e9pw/v1/share-nonce" + inv + nonce).digest()
mac_key = HKDF(hashes.SHA256(), 32, inv, b"1e9pw/v1/share-invite-mac").derive(secret)

context = inv + account + group + pack(">BQ", 2, expires)
recipient = (
    member
    + enc_key.public_key().public_bytes_raw()
    + sign_key.public_key().public_bytes_raw()
    + text("小王")
)
owner_mac = hmac.digest(
    mac_key,
    b"1e9pw/v1/share-owner" + context + owner.public_key().public_bytes_raw()
    + commitment + text("https://vault.example.com") + text("小张") + text("项目A"),
    "sha256",
)
request = context + recipient + token_hash
member_mac = hmac.digest(mac_key, b"1e9pw/v1/share-member" + request, "sha256")
claim = sign_key.sign(b"1e9pw/v1/share-claim" + request + member_mac)
reveal = owner.sign(b"1e9pw/v1/share-reveal" + context + claim + nonce)

# 只验证授权签名输入，enc 和 ct 使用固定模拟字节。HPKE 自身另验 RFC 9180。
enc, ct = bytes(range(32)), bytes(range(32, 100))
prefix = b"1e9pw/v1/group-share-sign" + account + group + recipient
grant = prefix + pack(">BQQ", 2, 0x0102030405060708, 257) + sha256(enc + ct).digest()
revoked = prefix + pack(">BQQ", 3, 0x0102030405060708, 258) + sha256(b"").digest()
assert len(grant) == len(revoked) == len(prefix) + 17 + 32
print(json.dumps({
    "owner_mac": owner_mac.hex(),
    "member_mac": member_mac.hex(),
    "claim_signature": claim.hex(),
    "owner_signature": reveal.hex(),
    "grant_message": grant.hex(),
    "grant_signature": owner.sign(grant).hex(),
    "revocation_message": revoked.hex(),
    "revocation_signature": owner.sign(revoked).hex(),
}, indent=2))
