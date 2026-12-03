//! Hand-picked proteins, one per day, no repeats until the list runs out.

pub struct Pick {
    pub code: &'static str,
    pub name: &'static str,
    pub note: &'static str,
}

pub fn list() -> Vec<Pick> {
    include_str!("../../data/daily.tsv")
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| {
            let mut f = l.split('\t');
            Some(Pick { code: f.next()?, name: f.next()?, note: f.next()? })
        })
        .collect()
}

/// Today's date as a day count, in the user's time zone.
#[cfg(unix)]
pub fn day() -> i64 {
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        (t as i64 + tm.tm_gmtoff as i64).div_euclid(86_400)
    }
}
#[cfg(windows)]
pub fn day() -> i64 {
    let mut t = unsafe { std::mem::zeroed() };
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
    // Days since 1970, counting years from March so leap days come last.
    let (m, d) = (t.wMonth as i64, t.wDay as i64);
    let y = t.wYear as i64 - (m <= 2) as i64;
    let from_march = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    y * 365 + y / 4 - y / 100 + y / 400 + from_march - 719_468
}

pub fn for_day(day: i64) -> Pick {
    let mut l = list();
    let n = l.len() as i64;
    let gcd = |mut a: i64, mut b: i64| { while b != 0 { (a, b) = (b, a % b) } a };
    // Step through the list in big jumps so similar neighbours stay apart.
    let step = (n * 38 / 100..).find(|s| *s > 0 && gcd(*s, n) == 1).unwrap_or(1);
    l.swap_remove((day * step).rem_euclid(n) as usize)
}

/// Any pick except the one already showing.
pub fn random(not: &str) -> Pick {
    use std::hash::{BuildHasher, Hasher};
    // Every RandomState is seeded differently, which is random enough here.
    let n = std::collections::hash_map::RandomState::new().build_hasher().finish() as usize;
    let mut l = list();
    l.retain(|p| p.code != not);
    let i = n % l.len();
    l.swap_remove(i)
}

pub fn about(code: &str) -> Option<Pick> {
    list().into_iter().find(|p| p.code == code)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn random_never_repeats_and_varies() {
        let seen: std::collections::HashSet<_> = (0..200).map(|_| random("1EMA").code).collect();
        assert!(!seen.contains("1EMA"));
        assert!(seen.len() > 50);
    }
    #[test]
    fn every_protein_comes_up_once_per_cycle() {
        let l = list();
        let seen: std::collections::HashSet<_> = (0..l.len() as i64).map(|d| for_day(20_000 + d).code).collect();
        assert_eq!(seen.len(), l.len());
        for p in l {
            assert_eq!(crate::fetch::normalize(p.code).as_deref(), Some(p.code));
            assert!(!p.name.is_empty() && p.note.len() < 90, "{}", p.code);
        }
    }
}
