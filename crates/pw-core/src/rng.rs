//! 随机数。
//!
//! - 生产代码用 [`os_rng()`]（操作系统随机源，`getrandom`）。
//! - 测试用 [`DeterministicRng`]（同一个种子得到同一串输出），保证测试结果稳定。
//!
//! 所有需要随机数的 API 都接收 `&mut R where R: CryptoRng + ?Sized`。

use rand_core::{Infallible, TryCryptoRng, TryRng};
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, ZeroizeOnDrop};

pub use rand_core::{CryptoRng, Rng};

/// 操作系统随机源（取随机数失败时 panic——这种情况下继续运行更危险）。
pub type OsRng = rand_core::UnwrapErr<getrandom::SysRng>;

/// 取一个操作系统随机源。
pub fn os_rng() -> OsRng {
    rand_core::UnwrapErr(getrandom::SysRng)
}

/// 确定性随机源：SHA-256(种子 ‖ 计数器) 串起来。**只用于测试。**
///
/// 同一个种子永远得到同一串输出，用来让测试稳定可复现。
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct DeterministicRng {
    seed: [u8; 32],
    counter: u64,
    block: [u8; 32],
    pos: usize,
}

impl DeterministicRng {
    /// 用一个 64 位数作种子。
    pub fn from_seed_u64(seed: u64) -> Self {
        let mut s = [0u8; 32];
        s[..8].copy_from_slice(&seed.to_le_bytes());
        Self::from_seed(s)
    }

    /// 用 32 字节作种子。
    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self {
            seed,
            counter: 0,
            block: [0; 32],
            pos: 32,
        }
    }

    fn refill(&mut self) {
        let mut h = Sha256::new();
        h.update(b"1e9pw/test-rng");
        h.update(self.seed);
        h.update(self.counter.to_le_bytes());
        self.block.copy_from_slice(&h.finalize());
        self.counter += 1;
        self.pos = 0;
    }
}

impl std::fmt::Debug for DeterministicRng {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DeterministicRng")
    }
}

impl TryRng for DeterministicRng {
    type Error = Infallible;

    fn try_next_u32(&mut self) -> Result<u32, Infallible> {
        let mut b = [0u8; 4];
        self.try_fill_bytes(&mut b)?;
        Ok(u32::from_le_bytes(b))
    }

    fn try_next_u64(&mut self) -> Result<u64, Infallible> {
        let mut b = [0u8; 8];
        self.try_fill_bytes(&mut b)?;
        Ok(u64::from_le_bytes(b))
    }

    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), Infallible> {
        for byte in dst.iter_mut() {
            if self.pos == 32 {
                self.refill();
            }
            *byte = self.block[self.pos];
            self.pos += 1;
        }
        Ok(())
    }
}

// 输出不可预测性只取决于种子保密；只在测试里用，标成 CryptoRng 以便注入。
impl TryCryptoRng for DeterministicRng {}

/// 在 `0..n` 里均匀取一个数（拒绝采样，没有取模偏差）。`n` 必须大于 0。
pub(crate) fn uniform_below<R: CryptoRng + ?Sized>(rng: &mut R, n: u32) -> u32 {
    assert!(n > 0, "uniform_below: n 必须大于 0");
    // 拒绝区间：保留 [0, zone) 内的值，zone 是 n 的整数倍。
    let zone = u32::MAX - (u32::MAX - n + 1) % n;
    loop {
        let v = rng.next_u32();
        if v <= zone {
            return v % n;
        }
    }
}

/// 生成随机字节数组。
pub(crate) fn random_array<const N: usize, R: CryptoRng + ?Sized>(rng: &mut R) -> [u8; N] {
    let mut b = [0u8; N];
    rng.fill_bytes(&mut b);
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_rng_is_repeatable() {
        let mut a = DeterministicRng::from_seed_u64(7);
        let mut b = DeterministicRng::from_seed_u64(7);
        let mut c = DeterministicRng::from_seed_u64(8);
        let (x, y, z) = (a.next_u64(), b.next_u64(), c.next_u64());
        assert_eq!(x, y);
        assert_ne!(x, z);
    }

    #[test]
    fn uniform_below_stays_in_range() {
        let mut r = DeterministicRng::from_seed_u64(1);
        let mut seen = [false; 7];
        for _ in 0..1000 {
            let v = uniform_below(&mut r, 7);
            assert!(v < 7);
            seen[v as usize] = true;
        }
        assert!(seen.iter().all(|s| *s));
        assert_eq!(uniform_below(&mut r, 1), 0);
    }

    #[test]
    fn os_rng_works() {
        let mut r = os_rng();
        let a: [u8; 32] = random_array(&mut r);
        let b: [u8; 32] = random_array(&mut r);
        assert_ne!(a, b);
    }
}
