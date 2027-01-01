//! The account that owns a file, by its name.
use std::{ffi::CStr, mem, ptr};

/// The number of an account. It is the same for all of its files.
pub(crate) type Account = u32;

/// The name of an account. One that was deleted only has its number.
pub(crate) fn account_name(account: Account) -> String {
    let mut room = vec![0 as libc::c_char; 16 * 1024];
    // SAFETY: every field of this struct may be zero, and both it and the room
    // for its texts outlive the use of them.
    unsafe {
        let mut entry: libc::passwd = mem::zeroed();
        let mut found = ptr::null_mut();
        let failed = libc::getpwuid_r(
            account,
            &mut entry,
            room.as_mut_ptr(),
            room.len(),
            &mut found,
        );
        if failed == 0 && !found.is_null() && !entry.pw_name.is_null() {
            let name = CStr::from_ptr(entry.pw_name).to_string_lossy();
            if !name.is_empty() {
                return name.into_owned();
            }
        }
    }
    account.to_string()
}

/// Who owns a file, if that is known. Saved maps don't tell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Owner(Account);

impl Default for Owner {
    fn default() -> Self {
        // Linux never gives out this number.
        Self(Account::MAX)
    }
}

impl Owner {
    pub(crate) fn new(account: Account) -> Self {
        Self(account)
    }

    pub(crate) fn account(self) -> Option<Account> {
        (self != Self::default()).then_some(self.0)
    }
}

/// The account that SpaceClarity runs for.
pub(crate) fn own_account() -> Account {
    // SAFETY: this only asks for a number.
    unsafe { libc::geteuid() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accounts_have_names() {
        assert_eq!(account_name(0), "root");
        assert_eq!(account_name(3_999_999_999), "3999999999");
        assert!(!account_name(own_account()).is_empty());
    }
}
