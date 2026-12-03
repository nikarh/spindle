//! Model names, ported from drive-failure-stats' `src/model.rs`: the key a model is matched on, Seagate hard disk or
//! not, SSD or not. The key is a contract with that data: keep this exactly as drive-failure-stats has it, tests
//! included.

/// Whitespace collapsed, as written in the data.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "kept as drive-failure-stats has it")
)]
#[must_use]
pub fn clean(name: &str) -> String {
    name.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Vendor words some sources put before the model number, and others leave out.
const VENDORS: &[&str] = &[
    "WDC", "WD", "HGST", "HITACHI", "TOSHIBA", "SEAGATE", "SAMSUNG", "MICRON", "CRUCIAL", "INTEL",
];

/// The model number a name is matched on: upper case, `_` as spaces, without a leading vendor word, and without
/// the `-xxxx` suffix smartctl reports for some vendors (`ST12000NM0008-2H3101` is Backblaze's `ST12000NM0008`).
#[must_use]
pub fn key(name: &str) -> String {
    let upper = name.to_ascii_uppercase().replace('_', " ");
    let mut words: Vec<&str> = upper.split_whitespace().collect();
    if words.len() > 1 && words.first().is_some_and(|w| VENDORS.contains(w)) {
        words.remove(0);
    }
    if let Some(last) = words.last_mut()
        && let Some((number, _)) = last.split_once('-')
        && !number.is_empty()
    {
        *last = number;
    }
    words.join(" ")
}

/// Seagate's hard disks (`ST…`), whose attributes 1, 7 and 188 pack several counters into one raw value.
#[must_use]
pub fn seagate_hdd(key: &str) -> bool {
    key.strip_prefix("ST")
        .and_then(|rest| rest.chars().next())
        .is_some_and(|c| c.is_ascii_digit())
}

/// Solid-state drives (Backblaze's boot drives).
#[must_use]
pub fn ssd(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    ["SSD", "MTFD", "DELLBOSS", "SSDSC"]
        .iter()
        .any(|m| upper.contains(m))
        || key(name).starts_with("MZ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_match_smartctl() {
        assert_eq!(key("ST12000NM0008"), key("ST12000NM0008-2H3101"));
        assert_eq!(key("WDC WUH721414ALE6L4"), "WUH721414ALE6L4");
        assert_eq!(key("WDC  WD40EFRX-68N32N0"), key("WDC WD40EFRX"));
        assert_eq!(key("HGST HUH721212ALE604"), "HUH721212ALE604");
        assert_eq!(key("TOSHIBA MG07ACA14TA"), "MG07ACA14TA");
        assert_eq!(
            key("Micron_5400_MTFDDAK480TGA"),
            key("Micron 5400 MTFDDAK480TGA")
        );
        assert_eq!(key("SAMSUNG MZ7L3480HCHQ-00A07"), "MZ7L3480HCHQ");
        assert_eq!(key("Seagate SSD"), "SSD");
        assert_eq!(clean(" WDC   WUH721414ALE6L4 "), "WDC WUH721414ALE6L4");
    }

    #[test]
    fn kinds() {
        assert!(seagate_hdd("ST8000NM0055"));
        assert!(!seagate_hdd("STX"));
        assert!(!seagate_hdd("WUH721414ALE6L4"));
        assert!(ssd("CT250MX500SSD1"));
        assert!(ssd("SAMSUNG MZ7L3480HCHQ"));
        assert!(ssd("DELLBOSS VD"));
        assert!(!ssd("TOSHIBA MG10ACA20TE"));
    }
}
