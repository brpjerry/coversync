//! Pairing codes: what a logged-in browser's Add device makes, and a device
//! trades for its token at `POST /api/pair`.
//!
//! A code is 8 characters of Crockford base32 (40 random bits), works once,
//! and expires after 10 minutes. They are kept in memory only: a restart
//! cancels them, as closing the dialog does. The route itself is rate-limited.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde::Serialize;

use super::store::Scope;

/// How long a code works.
pub const LIFETIME: Duration = Duration::from_secs(10 * 60);
/// How long a code that has ended is remembered after its lifetime, so the
/// dialog can say what happened and a device trying it is told why.
const LINGER: Duration = Duration::from_secs(10 * 60);

/// Crockford's base32: digits and letters without I, L, O and U.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Waiting,
    /// Taken by a device, whose token is being issued.
    Claimed,
    Paired(i64),
    /// It was sent over plain http, so it may have been seen on the way.
    Cancelled,
    /// Its device got no token.
    Failed,
}

struct Pairing {
    code: String,
    name: String,
    scope: Scope,
    replace: Option<i64>,
    made: Instant,
    state: State,
}

impl Pairing {
    fn expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.made) >= LIFETIME
    }
}

/// A code, as Add device shows it while the device pairs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Status {
    Waiting {
        /// Seconds left.
        expires_in: u64,
    },
    /// A device redeemed it.
    Paired {
        device: i64,
    },
    Expired,
    Cancelled,
    Failed,
}

/// What a device that redeemed a code gets its token for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Claim {
    pub id: String,
    pub name: String,
    pub scope: Scope,
    pub replace: Option<i64>,
}

/// Why a code was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// No such code.
    Wrong,
    /// It expired, or was cancelled.
    Expired,
    /// A device has used it already.
    Used,
}

#[derive(Default)]
pub struct Pairings {
    /// By id, which only the browser that made the code knows.
    codes: HashMap<String, Pairing>,
}

impl Pairings {
    /// Forget codes that ended a while ago.
    fn prune(&mut self, now: Instant) {
        self.codes
            .retain(|_, p| now.saturating_duration_since(p.made) < LIFETIME + LINGER);
    }

    /// Make a code for a device to pair as `name` with `scope`, taking over
    /// `replace`'s entry if given. Returns the pairing's id and the code.
    pub fn create(
        &mut self,
        name: String,
        scope: Scope,
        replace: Option<i64>,
        now: Instant,
    ) -> (String, String) {
        self.prune(now);
        let (id, code) = (super::store::random_secret(), new_code());
        self.codes.insert(
            id.clone(),
            Pairing {
                code: code.clone(),
                name,
                scope,
                replace,
                made: now,
                state: State::Waiting,
            },
        );
        (id, code)
    }

    /// Take a waiting code for a device: the code is used up from here on.
    /// `code` is already [`normalize`]d.
    pub fn redeem(&mut self, code: &str, now: Instant) -> Result<Claim, Refused> {
        self.prune(now);
        let (id, p) = self
            .codes
            .iter_mut()
            .find(|(_, p)| p.code == code)
            .ok_or(Refused::Wrong)?;
        match p.state {
            State::Waiting if !p.expired(now) => {
                p.state = State::Claimed;
                Ok(Claim {
                    id: id.clone(),
                    name: p.name.clone(),
                    scope: p.scope,
                    replace: p.replace,
                })
            }
            State::Waiting | State::Cancelled => Err(Refused::Expired),
            State::Claimed | State::Paired(_) | State::Failed => Err(Refused::Used),
        }
    }

    /// Note what became of the code with this id.
    pub fn set_state(&mut self, id: &str, state: State) {
        if let Some(p) = self.codes.get_mut(id) {
            p.state = state;
        }
    }

    /// Cancel `code` if it's waiting: it was sent where it may have been seen.
    pub fn cancel(&mut self, code: &str) {
        for p in self.codes.values_mut() {
            if p.code == code && p.state == State::Waiting {
                p.state = State::Cancelled;
            }
        }
    }

    pub fn status(&mut self, id: &str, now: Instant) -> Option<Status> {
        self.prune(now);
        let p = self.codes.get(id)?;
        Some(match p.state {
            State::Waiting | State::Claimed if p.expired(now) => Status::Expired,
            State::Waiting | State::Claimed => Status::Waiting {
                expires_in: (LIFETIME - now.saturating_duration_since(p.made)).as_secs(),
            },
            State::Paired(device) => Status::Paired { device },
            State::Cancelled => Status::Cancelled,
            State::Failed => Status::Failed,
        })
    }

    /// The dialog closed: a code still waiting stops working.
    pub fn close(&mut self, id: &str) {
        self.codes.remove(id);
    }
}

/// 40 random bits as 8 characters of Crockford base32.
fn new_code() -> String {
    let mut bytes = [0u8; 5];
    getrandom::fill(&mut bytes).expect("the system gives random bytes");
    let bits = bytes.iter().fold(0u64, |n, &b| n << 8 | u64::from(b));
    (0..8)
        .map(|i| ALPHABET[(bits >> (35 - 5 * i) & 31) as usize] as char)
        .collect()
}

/// A code as typed: any case, with or without its hyphen and spaces, and
/// with O for 0 and I or L for 1, as Crockford's base32 allows. `None` if it
/// can't be one.
pub fn normalize(typed: &str) -> Option<String> {
    let mut code = String::with_capacity(8);
    for c in typed.chars() {
        let c = match c.to_ascii_uppercase() {
            '-' | ' ' => continue,
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        };
        if !c.is_ascii() || !ALPHABET.contains(&(c as u8)) || code.len() == 8 {
            return None;
        }
        code.push(c);
    }
    (code.len() == 8).then_some(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn waiting(p: &mut Pairings, now: Instant) -> (String, String) {
        p.create("Phone".into(), Scope::Manage, None, now)
    }

    #[test]
    fn codes_are_crockford_base32() {
        for _ in 0..200 {
            let code = new_code();
            assert_eq!(code.len(), 8);
            assert!(code.bytes().all(|b| ALPHABET.contains(&b)), "{code}");
            assert_eq!(normalize(&code).as_deref(), Some(code.as_str()));
        }
        assert_eq!(normalize("k7qm-4ztd").as_deref(), Some("K7QM4ZTD"));
        assert_eq!(normalize(" K7QM 4ZTD ").as_deref(), Some("K7QM4ZTD"));
        assert_eq!(normalize("O1IL-oilx").as_deref(), Some("0111011X"));
        for bad in [
            "",
            "K7QM-4ZT",
            "K7QM-4ZTDX",
            "K7QM-4ZTU",
            "K7QM_4ZTD",
            "K7QM-4ZTÉ",
        ] {
            assert_eq!(normalize(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_code_works_once() {
        let t0 = Instant::now();
        let mut p = Pairings::default();
        let (id, code) = waiting(&mut p, t0);
        assert_eq!(
            p.status(&id, t0),
            Some(Status::Waiting {
                expires_in: LIFETIME.as_secs()
            })
        );
        let claim = p.redeem(&code, t0).unwrap();
        assert_eq!(
            (claim.id.as_str(), claim.name.as_str()),
            (id.as_str(), "Phone")
        );
        // Until its device has the token, the dialog goes on waiting.
        assert!(matches!(p.status(&id, t0), Some(Status::Waiting { .. })));
        assert_eq!(p.redeem(&code, t0), Err(Refused::Used));
        p.set_state(&id, State::Paired(7));
        assert_eq!(p.status(&id, t0), Some(Status::Paired { device: 7 }));
        assert_eq!(p.redeem(&code, t0), Err(Refused::Used));
        // Closing the dialog forgets it.
        p.close(&id);
        assert_eq!(p.status(&id, t0), None);
        assert_eq!(p.redeem(&code, t0), Err(Refused::Wrong));
    }

    #[test]
    fn codes_expire_after_ten_minutes() {
        let t0 = Instant::now();
        let mut p = Pairings::default();
        let (id, code) = waiting(&mut p, t0);
        let almost = t0 + LIFETIME - Duration::from_secs(1);
        assert_eq!(
            p.status(&id, almost),
            Some(Status::Waiting { expires_in: 1 })
        );
        let late = t0 + LIFETIME;
        assert_eq!(p.status(&id, late), Some(Status::Expired));
        assert_eq!(p.redeem(&code, late), Err(Refused::Expired));
        // Forgotten a while later.
        let later = t0 + LIFETIME + LINGER;
        assert_eq!(p.status(&id, later), None);
        assert_eq!(p.redeem(&code, later), Err(Refused::Wrong));
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn a_code_that_was_seen_is_cancelled() {
        let t0 = Instant::now();
        let mut p = Pairings::default();
        let (id, code) = waiting(&mut p, t0);
        let (other, _) = waiting(&mut p, t0);
        p.cancel(&code);
        assert_eq!(p.status(&id, t0), Some(Status::Cancelled));
        assert_eq!(p.redeem(&code, t0), Err(Refused::Expired));
        // Only the one sent.
        assert!(matches!(p.status(&other, t0), Some(Status::Waiting { .. })));
    }
}
