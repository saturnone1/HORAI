//! Whether the Windows firewall lets this program receive from other computers. It only looks;
//! nothing is changed.

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// A rule blocks this program.
    Blocked,
    /// No rule lets it receive, which blocks as well.
    NotAllowed,
    Allowed,
    /// The firewall is off, not the one of Windows, or could not be asked.
    Unknown,
}

#[derive(Debug, Clone, Serialize)]
pub struct Firewall {
    pub udp: Verdict,
    pub tcp: Verdict,
    /// The file a rule has to name.
    pub program: String,
}

pub fn look() -> Firewall {
    let program = std::env::current_exe().unwrap_or_default();
    let path = program.to_string_lossy().to_lowercase();
    let rules = rules();
    let verdict = |protocol| {
        rules
            .as_deref()
            .map_or(Verdict::Unknown, |r| judge(r, &path, protocol))
    };
    Firewall {
        udp: verdict("17"),
        tcp: verdict("6"),
        program: program
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default(),
    }
}

/// Lines such as `v2.32|Action=Allow|Active=TRUE|Dir=In|Protocol=17|App=C:\x.exe|`.
fn judge(rules: &str, program: &str, protocol: &str) -> Verdict {
    let mut allowed = false;
    for line in rules.lines() {
        let field = |name: &str| {
            line.split('|')
                .find_map(|part| part.strip_prefix(name)?.strip_prefix('='))
        };
        let ours = field("App").is_some_and(|app| app.to_lowercase() == program);
        let applies = ours
            && field("Dir") == Some("In")
            && field("Active").is_some_and(|v| v.eq_ignore_ascii_case("true"))
            && field("Protocol").unwrap_or(protocol) == protocol;
        if applies {
            match field("Action") {
                // Blocking wins over allowing.
                Some("Block") => return Verdict::Blocked,
                Some("Allow") => allowed = true,
                _ => {}
            }
        }
    }
    if allowed {
        Verdict::Allowed
    } else {
        Verdict::NotAllowed
    }
}

/// The rules as text, or `None` where there is nothing to look at. Not with `reg query`, which
/// can take a minute for all of them.
#[cfg(windows)]
fn rules() -> Option<String> {
    use windows_registry::LOCAL_MACHINE;
    const POLICY: &str =
        r"SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy";
    let on = ["PublicProfile", "StandardProfile"].iter().any(|profile| {
        let key = LOCAL_MACHINE.open(format!(r"{POLICY}\{profile}"));
        key.and_then(|key| key.get_u32("EnableFirewall"))
            .is_ok_and(|on| on == 1)
    });
    if !on {
        return None;
    }
    let key = LOCAL_MACHINE
        .open(format!(r"{POLICY}\FirewallRules"))
        .ok()?;
    let rules = key.values().ok()?;
    let lines: Vec<_> = rules
        .filter_map(|(_, rule)| String::try_from(rule).ok())
        .collect();
    Some(lines.join("\n"))
}

#[cfg(not(windows))]
fn rules() -> Option<String> {
    None
}

#[test]
fn rules_are_read_like_the_firewall_does() {
    let rule = |action: &str, more: &str| {
        format!("v2.32|Action={action}|Active=TRUE|Dir=In|{more}App=C:\\H.exe|Name=x|")
    };
    let verdict = |rules: &[String]| judge(&rules.join("\n"), "c:\\h.exe", "17");
    assert_eq!(verdict(&[]), Verdict::NotAllowed);
    assert_eq!(verdict(&[rule("Allow", "Protocol=17|")]), Verdict::Allowed);
    assert_eq!(
        verdict(&[rule("Allow", "Protocol=6|")]),
        Verdict::NotAllowed
    );
    let both = [rule("Allow", ""), rule("Block", "Protocol=17|")];
    assert_eq!(verdict(&both), Verdict::Blocked);
    let off = rule("Allow", "").replace("Active=TRUE", "Active=FALSE");
    assert_eq!(verdict(&[off]), Verdict::NotAllowed);
}
