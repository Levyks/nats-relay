//! Which type a subject carries, by rules a user writes: templates such as
//! `rpc.{service}.{caller}.{method}` for calls, and mappings with NATS wildcards.

use crate::{Schemas, subject};
use relay_api::decode::{CallRules, Format, Method, Profile};
use relay_api::messages::Step;

/// Mappings of one profile.
const MAPPINGS: usize = 500;

/// The names a template gives to parts of a subject.
pub type Tokens = Vec<(String, String)>;

/// Fits a subject to a pattern with `*`, a last `>` and `{name}` tokens.
pub fn matches(pattern: &str, subject: &str) -> Option<Tokens> {
    let mut tokens = Vec::new();
    subject::fit(pattern, subject, |wanted, part| {
        if let Some(name) = name_of(wanted) {
            tokens.push((name.to_owned(), part.to_owned()));
            return true;
        }
        wanted == "*" || wanted == part
    })
    .then_some(tokens)
}

fn name_of(token: &str) -> Option<&str> {
    token
        .strip_prefix('{')?
        .strip_suffix('}')
        .filter(|name| !name.is_empty() && !name.contains(['{', '}']))
}

pub fn token<'a>(tokens: &'a Tokens, name: &str) -> Option<&'a str> {
    tokens
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, value)| value.as_str())
}

pub fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    if name.is_empty() {
        return None;
    }
    headers
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, value)| value.as_str())
}

/// Why a pattern cannot be used.
pub fn check_pattern(pattern: &str) -> Result<(), String> {
    let mut parts = pattern.split('.').peekable();
    while let Some(part) = parts.next() {
        let fine = !part.is_empty()
            && !part.contains(char::is_whitespace)
            && (part == "*"
                || (part == ">" && parts.peek().is_none())
                || name_of(part).is_some()
                || !part.contains(['*', '>', '{', '}']));
        if !fine {
            return Err(format!(
                "\u{201c}{pattern}\u{201d} is not a subject pattern."
            ));
        }
    }
    Ok(())
}

pub fn check_profile(profile: &Profile) -> Result<(), String> {
    if profile.name.trim().is_empty() || profile.name.len() > 100 {
        return Err("A profile needs a name of at most 100 characters.".into());
    }
    if profile.mappings.len() > MAPPINGS {
        return Err(format!("A profile has at most {MAPPINGS} mappings."));
    }
    for mapping in &profile.mappings {
        check_pattern(&mapping.pattern)?;
    }
    if let Some(calls) = &profile.calls {
        check_pattern(&calls.call)?;
        if !calls.call.split('.').any(|p| p == "{method}") {
            return Err("The subject of a call needs a {method} token.".into());
        }
        for pattern in [&calls.up, &calls.down] {
            if !pattern.is_empty() {
                check_pattern(pattern)?;
            }
        }
        if !calls.method_token.is_empty() && !calls.method_token.contains("{method}") {
            return Err("The method token needs {method}.".into());
        }
    }
    Ok(())
}

/// A template as the subject to subscribe to.
pub fn wildcard(template: &str) -> String {
    let parts: Vec<&str> = template
        .split('.')
        .map(|part| if name_of(part).is_some() { "*" } else { part })
        .collect();
    parts.join(".")
}

/// Whether every subject that fits `narrow` fits `wide` too.
pub fn covers(wide: &str, narrow: &str) -> bool {
    subject::fit(wide, narrow, |w, n| n != ">" && (w == "*" || w == n))
}

/// What to subscribe to so as to see the calls of the enabled profiles. Reply
/// inboxes are part of it where a `down` pattern is under `_INBOX`, or where there is
/// no `down` and the profile asks for them.
pub fn subscriptions(profiles: &[Profile]) -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for calls in profiles
        .iter()
        .filter(|p| p.enabled)
        .filter_map(|p| p.calls.as_ref())
    {
        let inboxes = match calls.down.is_empty() && calls.inboxes {
            true => "_INBOX.>",
            false => "",
        };
        for template in [&calls.call, &calls.up, &calls.down, &inboxes.to_owned()] {
            if template.is_empty() {
                continue;
            }
            let subject = if template == &calls.down && template.starts_with("_INBOX.") {
                "_INBOX.>".to_owned()
            } else {
                wildcard(template)
            };
            if !all.iter().any(|have| covers(have, &subject)) {
                all.retain(|have| !covers(&subject, have));
                all.push(subject);
            }
        }
    }
    all
}

/// What the rules make of a subject.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolution<'a> {
    pub profile: Option<&'a Profile>,
    pub format: Format,
    pub method: Option<Method>,
    pub tokens: Tokens,
    pub steps: Vec<Step>,
    /// Something that does not add up, for the person to see.
    pub problem: Option<String>,
}

pub(crate) fn step(what: &str, from: impl Into<String>, result: impl Into<String>) -> Step {
    Step {
        what: what.into(),
        from: from.into(),
        result: result.into(),
    }
}

/// The method that the tokens of a subject name.
pub fn method_of(rules: &CallRules, tokens: &Tokens, schemas: &Schemas) -> Result<Method, String> {
    let wanted = token(tokens, "method").ok_or("The subject has no method token.")?;
    let service = token(tokens, "service");
    let template = match rules.method_token.as_str() {
        "" => "{method}",
        template => template,
    };
    let package = rules.package.as_str();
    let found: Vec<&Method> = schemas
        .methods()
        .iter()
        .filter(|method| {
            let Some((full, name)) = method.path.split_once('/') else {
                return false;
            };
            let (its_package, short) = full.rsplit_once('.').unwrap_or(("", full));
            let qualified = service.is_some_and(|s| s.contains('.'));
            if !qualified && !package.is_empty() && its_package != package {
                return false;
            }
            if service.is_some_and(|s| s != short && s != full) {
                return false;
            }
            template
                .replace("{service}", short)
                .replace("{method}", name)
                == wanted
        })
        .collect();
    match found[..] {
        [method] => Ok(method.clone()),
        [] if package.is_empty() => Err(format!("No method is named by \u{201c}{wanted}\u{201d}.")),
        [] => Err(format!(
            "No method of {package} is named by \u{201c}{wanted}\u{201d}."
        )),
        _ => {
            let all: Vec<&str> = found.iter().map(|m| m.path.as_str()).collect();
            Err(format!(
                "\u{201c}{wanted}\u{201d} is ambiguous: {}.",
                all.join(", ")
            ))
        }
    }
}

/// Why the method header says something else than the subject, if it does.
pub fn disagreement(
    rules: &CallRules,
    method: &Method,
    headers: &[(String, String)],
) -> Option<String> {
    let said = header(headers, &rules.method_header)?;
    let plain = said.trim_start_matches('/');
    let path = method.path.as_str();
    let agrees = plain == path
        || plain.replace('/', ".") == path.replace('/', ".")
        || (!rules.package.is_empty() && format!("{}.{plain}", rules.package) == path);
    (!agrees).then(|| {
        format!(
            "The header {} says {said}, the subject says {path}.",
            rules.method_header
        )
    })
}

/// Whether a status header reports an error.
pub fn is_error_status(status: &str) -> bool {
    !(status.trim().parse() == Ok(0_i64) || status.trim().eq_ignore_ascii_case("ok"))
}

/// The first rule of the enabled profiles that fits, in their order.
pub fn resolve<'a>(
    profiles: &'a [Profile],
    schemas: &Schemas,
    subject: &str,
    headers: &[(String, String)],
) -> Resolution<'a> {
    let mut steps = Vec::new();
    let mut problem = None;
    let mut tokens = Tokens::new();
    for profile in profiles.iter().filter(|p| p.enabled) {
        if let Some(calls) = &profile.calls
            && let Some(found) = matches(&calls.call, subject)
        {
            steps.push(step("rule", &calls.call, &profile.name));
            for (name, value) in &found {
                steps.push(step("token", format!("{{{name}}}"), value));
            }
            match method_of(calls, &found, schemas) {
                Ok(method) => {
                    let by = token(&found, "method").unwrap_or_default();
                    steps.push(step("method", by, &method.path));
                    steps.push(step("type", &method.path, &method.input));
                    problem = disagreement(calls, &method, headers);
                    if let Some(problem) = &problem {
                        steps.push(step("problem", &calls.method_header, problem));
                    }
                    return Resolution {
                        profile: Some(profile),
                        format: Format::Protobuf {
                            type_name: method.input.clone(),
                            reply_type: Some(method.output.clone()),
                        },
                        method: Some(method),
                        tokens: found,
                        steps,
                        problem,
                    };
                }
                Err(reason) => {
                    steps.push(step("problem", &calls.call, &reason));
                    problem.get_or_insert(reason);
                    tokens = found;
                }
            }
        }
        if let Some(mapping) = profile
            .mappings
            .iter()
            .find(|m| matches(&m.pattern, subject).is_some())
        {
            steps.push(step("rule", &mapping.pattern, &profile.name));
            if let Format::Protobuf { type_name, .. } = &mapping.format {
                steps.push(step("type", &mapping.pattern, type_name));
            }
            return Resolution {
                profile: Some(profile),
                format: mapping.format.clone(),
                method: None,
                tokens,
                steps,
                problem,
            };
        }
    }
    // A reply that reports an error says so itself, whatever subject it comes on.
    for profile in profiles.iter().filter(|p| p.enabled) {
        if let Some(calls) = &profile.calls
            && !calls.error_type.is_empty()
            && header(headers, &calls.status_header).is_some_and(is_error_status)
        {
            steps.push(step("type", &calls.status_header, &calls.error_type));
            return Resolution {
                profile: Some(profile),
                format: Format::Protobuf {
                    type_name: calls.error_type.clone(),
                    reply_type: None,
                },
                method: None,
                tokens,
                steps,
                problem,
            };
        }
    }
    Resolution {
        profile: None,
        format: Format::Guess,
        method: None,
        tokens,
        steps,
        problem,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::schema::tests::shop;
    use relay_api::decode::{Mapping, Prefix};

    pub(crate) fn rules() -> CallRules {
        CallRules {
            call: "rpc.{service}.{caller}.{method}".into(),
            package: "shop.v1".into(),
            method_header: "Rpc-Method".into(),
            call_id_header: "Rpc-Id".into(),
            status_header: "Rpc-Status".into(),
            frame_header: "Rpc-Frame".into(),
            sequence_header: "Rpc-Seq".into(),
            count_header: "Rpc-Count".into(),
            error_type: "shop.v1.Error".into(),
            control_type: "shop.v1.Control".into(),
            open_type: "shop.v1.Window".into(),
            up: "stream.{caller}.{stream}.up".into(),
            down: "_INBOX.{caller}.str.{stream}".into(),
            batch: Prefix::Varint,
            ..CallRules::default()
        }
    }

    pub(crate) fn profile() -> Profile {
        Profile {
            id: 1,
            name: "Shop".into(),
            enabled: true,
            calls: Some(rules()),
            mappings: vec![Mapping {
                pattern: "orders.>".into(),
                format: Format::Protobuf {
                    type_name: "shop.v1.Order".into(),
                    reply_type: None,
                },
            }],
        }
    }

    #[test]
    fn patterns_fit_as_nats_has_them() {
        assert!(matches("a.>", "a").is_none());
        assert!(matches("a.>", "a.b.c").is_some());
        assert!(matches("a.*", "a.b.c").is_none());
        assert!(matches("a.*", "a.").is_none());
        let tokens = matches("rpc.{service}.{method}", "rpc.Orders.Get").unwrap();
        assert_eq!(token(&tokens, "method"), Some("Get"));
        assert!(check_pattern("a.*.{x}.>").is_ok());
        for bad in ["a..b", "a.>.b", "a.b*", "a b", "a.{}", ""] {
            assert!(check_pattern(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn subscriptions_follow_the_profiles() {
        let mut profile = profile();
        assert_eq!(
            subscriptions(std::slice::from_ref(&profile)),
            ["rpc.*.*.*", "stream.*.*.up", "_INBOX.>"]
        );
        profile.calls.as_mut().unwrap().down = "rpc.*.*.*".into();
        assert_eq!(
            subscriptions(std::slice::from_ref(&profile)),
            ["rpc.*.*.*", "stream.*.*.up"]
        );
        // Without a pattern for the way back, the inboxes are watched if asked.
        let calls = profile.calls.as_mut().unwrap();
        calls.down = String::new();
        assert_eq!(
            subscriptions(std::slice::from_ref(&profile)),
            ["rpc.*.*.*", "stream.*.*.up"]
        );
        profile.calls.as_mut().unwrap().inboxes = true;
        assert_eq!(
            subscriptions(std::slice::from_ref(&profile)),
            ["rpc.*.*.*", "stream.*.*.up", "_INBOX.>"]
        );
        profile.enabled = false;
        assert!(subscriptions(&[profile]).is_empty());
    }

    #[test]
    fn the_first_rule_wins() {
        let schemas = shop();
        let mut off = profile();
        off.name = "Off".into();
        off.enabled = false;
        let mut second = profile();
        second.name = "Second".into();
        let all = [off, profile(), second];
        let found = resolve(&all, &schemas, "rpc.Orders.web.Get", &[]);
        assert_eq!(found.profile.unwrap().name, "Shop");
        assert_eq!(found.method.unwrap().path, "shop.v1.Orders/Get");
        assert_eq!(token(&found.tokens, "caller"), Some("web"));
        assert!(found.problem.is_none());
        assert!(found.steps.iter().any(|s| s.what == "method"));
        let plain = resolve(&all, &schemas, "metrics.cpu", &[]);
        assert_eq!((plain.profile, plain.format), (None, Format::Guess));
    }

    #[test]
    fn method_tokens_headers_and_doubts() {
        let schemas = shop();
        let mut profile = profile();
        let calls = profile.calls.as_mut().unwrap();
        calls.call = "a.{method}".into();
        calls.method_token = "{service}_{method}".into();
        let one = std::slice::from_ref(&profile);
        let header = |value: &str| vec![("Rpc-Method".to_owned(), value.to_owned())];
        let fine = resolve(one, &schemas, "a.Orders_Get", &header("shop.v1.Orders/Get"));
        assert!(fine.problem.is_none());
        let wrong = resolve(
            one,
            &schemas,
            "a.Orders_Get",
            &header("shop.v1.Orders/Watch"),
        );
        assert!(wrong.problem.unwrap().contains("Rpc-Method says"));
        let unknown = resolve(one, &schemas, "a.Orders_Lose", &[]);
        assert!(unknown.problem.unwrap().contains("Orders_Lose"));
        let other = "syntax = \"proto3\"; package shop.v1; message M {} \
                     service Carts { rpc Get(M) returns (M); }";
        let twice = Schemas::compile([
            ("shop/v1/orders.proto", crate::schema::tests::SHOP),
            ("shop/v1/money.proto", crate::schema::tests::MONEY),
            ("carts.proto", other),
        ])
        .unwrap();
        profile.calls.as_mut().unwrap().method_token = String::new();
        let both = resolve(std::slice::from_ref(&profile), &twice, "a.Get", &[]);
        assert!(both.problem.unwrap().contains("ambiguous"));
    }

    #[test]
    fn an_error_status_names_the_error_type_on_any_subject() {
        let status = vec![("Rpc-Status".to_owned(), "5".to_owned())];
        let all = [profile()];
        let found = resolve(&all, &shop(), "_INBOX.x.1", &status);
        assert!(
            matches!(found.format, Format::Protobuf { type_name, .. } if type_name == "shop.v1.Error")
        );
    }
}
