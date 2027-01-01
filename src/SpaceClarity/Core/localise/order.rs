//! The order of names by the rules that the system has for a language. Only
//! those languages have rules that were added to the system, which its own
//! language always was.
use std::{
    cmp::Ordering,
    collections::BTreeMap,
    ffi::{CString, c_char, c_int},
    sync::{Mutex, PoisonError},
};

unsafe extern "C" {
    // The crate `libc` has the rest, but not this one.
    fn strcoll_l(a: *const c_char, b: *const c_char, rules: libc::locale_t) -> c_int;
}

/// The rules for a language. They are never changed or given back.
#[derive(Clone, Copy)]
struct Rules(libc::locale_t);
// SAFETY: Nothing writes to them once they are loaded.
unsafe impl Send for Rules {}

/// A place where a language is spoken, for those whose code has none.
const PLACES: [(&str, &str); 9] = [
    ("de", "DE"),
    ("en", "US"),
    ("es", "ES"),
    ("ja", "JP"),
    ("ko", "KR"),
    ("ru", "RU"),
    ("tr", "TR"),
    ("vi", "VN"),
    ("fr", "FR"),
];

/// The names that the rules for a language can have, the best one first.
fn names(code: &str, own: &str) -> Vec<String> {
    let (language, place) = code.split_once('-').unwrap_or((code, ""));
    let mut names = Vec::new();
    let named = |text: &str| text.split(['_', '.', '@']).next() == Some(language);
    let encoding = own.to_ascii_lowercase().replace('-', "");
    if named(own) && encoding.contains(".utf8") {
        names.push(own.to_owned());
    }
    let usual = PLACES.iter().find(|(known, _)| *known == language);
    for place in [place, usual.map_or("", |(_, place)| *place)] {
        if !place.is_empty() {
            names.push(format!("{language}_{place}.UTF-8"));
        }
    }
    names
}

fn load(code: &str) -> Option<Rules> {
    let load = |name: String| {
        let name = CString::new(name).ok()?;
        // SAFETY: The name ends with a zero, and no other rules are given.
        let rules =
            unsafe { libc::newlocale(libc::LC_COLLATE_MASK, name.as_ptr(), std::ptr::null_mut()) };
        (!rules.is_null()).then_some(Rules(rules))
    };
    let names = names(code, &super::system_language());
    names.into_iter().find_map(load)
}

/// `None` if the system has no rules for the language.
pub(super) fn system(a: &str, b: &str, code: &str) -> Option<Ordering> {
    static KNOWN: Mutex<BTreeMap<String, Option<Rules>>> = Mutex::new(BTreeMap::new());
    let rules = {
        let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
        if !known.contains_key(code) {
            known.insert(code.to_owned(), load(code));
        }
        known[code]?
    };
    let (a, b) = (CString::new(a).ok()?, CString::new(b).ok()?);
    // SAFETY: Both texts end with a zero, and the rules stay for good.
    let order = unsafe { strcoll_l(a.as_ptr(), b.as_ptr(), rules.0) };
    Some(order.cmp(&0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_own_rules_come_before_the_usual_ones() {
        assert_eq!(
            names("de", "de_CH.UTF-8"),
            ["de_CH.UTF-8", "de_DE.UTF-8"].map(String::from)
        );
        assert_eq!(names("de", "en_US.UTF-8"), ["de_DE.UTF-8"]);
        assert_eq!(names("de", "de_DE@euro"), ["de_DE.UTF-8"]);
        assert_eq!(names("zh-CN", "C.utf8"), ["zh_CN.UTF-8"]);
        assert_eq!(
            names("fr-CA", "fr_BE.utf8"),
            ["fr_BE.utf8", "fr_CA.UTF-8", "fr_FR.UTF-8"].map(String::from)
        );
        assert!(names("none", "").is_empty());
    }

    #[test]
    fn rules_are_only_used_if_the_system_has_them() {
        assert_eq!(system("a", "b", "none"), None);
        for (code, a, b) in [("de", "Ä", "b"), ("en", "a", "B"), ("ru", "Ё", "ж")] {
            let order = system(a, b, code);
            assert!(order.is_none_or(Ordering::is_lt), "{code}");
            assert_eq!(system(b, a, code), order.map(Ordering::reverse));
        }
        assert_eq!(system("a\0", "b", "en"), None);
    }
}
