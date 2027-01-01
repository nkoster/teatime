//! An owner-supplied grant for a separate, local Unix account.
use std::{collections::BTreeSet, io, path::PathBuf, str::FromStr};

use teatime_protocol::{MAX_SESSIONS, Name, invalid};
use teatime_unix::effective_uid;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Grants {
    pub agent: Option<SessionGrant>,
    pub viewer: Option<SessionGrant>,
}

impl Grants {
    pub fn add(&mut self, flag: &str, spec: &str) -> io::Result<()> {
        let slot = match flag {
            "--agent-capture" => &mut self.agent,
            "--viewer" => &mut self.viewer,
            _ => return Err(invalid("unknown grant option")),
        };
        if slot.is_some() {
            return Err(invalid(format!("duplicate {flag}")));
        }
        *slot = Some(spec.parse()?);
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionGrant {
    pub(crate) uid: u32,
    pub(crate) sessions: BTreeSet<Name>,
    pub(crate) socket: PathBuf,
}

impl FromStr for SessionGrant {
    type Err = io::Error;

    fn from_str(value: &str) -> io::Result<Self> {
        let usage = || invalid("grant requires UID:SESSION[,SESSION...]:/absolute/socket");
        let (uid, rest) = value.split_once(':').ok_or_else(usage)?;
        let (names, path) = rest.split_once(':').ok_or_else(usage)?;
        let uid = uid.parse::<u32>().map_err(|_| usage())?;
        if matches!(uid, 0 | 65534 | u32::MAX) || uid == effective_uid() {
            return Err(invalid(
                "grant needs a distinct, non-root Unix account with a dedicated UID",
            ));
        }
        let socket = PathBuf::from(path);
        if !socket.is_absolute() || socket.file_name().is_none() {
            return Err(usage());
        }
        let mut sessions = BTreeSet::new();
        for name in names.split(',') {
            if sessions.len() == MAX_SESSIONS || !sessions.insert(name.parse()?) {
                return Err(invalid("too many or duplicate session names"));
            }
        }
        Ok(Self {
            uid,
            sessions,
            socket,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grants_require_a_distinct_account_and_bounded_explicit_names() {
        let uid = if effective_uid() == 10002 {
            10003
        } else {
            10002
        };
        let grant = |spec: &str| format!("{uid}:{spec}").parse::<SessionGrant>();
        assert_eq!(
            grant("work,build:/run/agent.sock").unwrap().sessions.len(),
            2
        );
        for bad in [
            "work",
            ":/sock",
            "*:/sock",
            "work,work:/sock",
            "a,:/sock",
            "a:relative",
        ] {
            assert!(grant(bad).is_err(), "{bad}");
        }
        for bad in [effective_uid(), 0, 65534, u32::MAX] {
            assert!(format!("{bad}:work:/sock").parse::<SessionGrant>().is_err());
        }
        let names = (0..=MAX_SESSIONS)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",");
        assert!(grant(&format!("{names}:/sock")).is_err());
    }
}
