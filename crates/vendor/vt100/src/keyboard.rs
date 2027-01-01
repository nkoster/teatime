//! Keyboard settings owned by the active terminal screen.
use alloc::string::String;

#[derive(Clone, Debug, Default)]
pub(crate) struct Keyboard {
    // Supporting only disambiguation requires one bit per saved setting.
    saved: u32,
    depth: u16,
    pub(crate) disambiguate: bool,
    pub(crate) modify_other_keys: u8,
}

impl Keyboard {
    pub(crate) fn apply(&mut self, prefix: u8, command: char, params: &vte::Params) -> bool {
        let mut iter = params.iter();
        let first = iter.next().unwrap_or(&[0]);
        let second = iter.next();
        if iter.next().is_some() {
            return false;
        }
        let [value] = *first else { return false };
        match (prefix, command, value, second) {
            (b'>', 'u', flags, None) => {
                self.saved = (self.saved << 1) | u32::from(self.disambiguate);
                self.depth = (self.depth + 1).min(32);
                self.disambiguate = flags & 1 != 0;
            }
            (b'<', 'u', count, None) => {
                let count = count.max(1);
                if count > self.depth {
                    self.disambiguate = false;
                    self.depth = 0;
                    self.saved = 0;
                } else {
                    self.disambiguate = (self.saved >> (count - 1)) & 1 != 0;
                    self.saved = self.saved.checked_shr(u32::from(count)).unwrap_or(0);
                    self.depth -= count;
                }
            }
            (b'=', 'u', flags, None | Some([1])) => self.disambiguate = flags & 1 != 0,
            (b'=', 'u', flags, Some([2])) => self.disambiguate |= flags & 1 != 0,
            (b'=', 'u', flags, Some([3])) => self.disambiguate &= flags & 1 == 0,
            (b'>', 'm', 4, Some([1])) => self.modify_other_keys = 1,
            (b'>', 'm', 4, Some([2])) => self.modify_other_keys = 2,
            (b'>', 'm', 4, Some([0])) => self.modify_other_keys = 0,
            (b'>', 'm' | 'n', 4, None) => self.modify_other_keys = 0,
            _ => return false,
        }
        true
    }

    pub(crate) fn write_diff(&self, out: &mut String, previous: &Self) {
        if self.disambiguate != previous.disambiguate {
            out.push_str(if self.disambiguate {
                "\x1b[=1u"
            } else {
                "\x1b[=0u"
            });
        }
        if self.modify_other_keys != previous.modify_other_keys {
            out.push_str(match self.modify_other_keys {
                1 => "\x1b[>4;1m",
                2 => "\x1b[>4;2m",
                _ => "\x1b[>4;0m",
            });
        }
    }
}

impl crate::Screen {
    /// Encode a modified ASCII key if an enhanced mode handles it.
    /// The caller supplies the unshifted key and handles ordinary text.
    #[must_use]
    pub fn enhanced_key(&self, ascii: u8, shift: bool, alt: bool, ctrl: bool) -> Option<String> {
        let special = matches!(ascii, 9 | 13 | 27 | 127);
        if !special && !(32..127).contains(&ascii) {
            return None;
        }
        let modified = ctrl || alt || (special && shift);
        let code = 1 + u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(ctrl);
        if self.disambiguate_keys() {
            (ascii == 27 || modified).then(|| format!("\x1b[{ascii};{code}u"))
        } else {
            match self.modify_other_keys() {
                1 if alt => Some(format!("\x1b[27;{code};{ascii}~")),
                2 if modified => Some(format!("\x1b[27;{code};{ascii}~")),
                _ => None,
            }
        }
    }
}
