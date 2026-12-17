//! The forms a model comes in on a PC (quantization, length of context), and what a longer
//! context costs there: measured at some lengths, estimated in between.

use fleet_common::api::Model;

pub const K: u64 = 1024;
/// What can be chosen, as far as the model goes. With less, agents have no room to work.
const STEPS: [u64; 9] = [64 * K, 96 * K, 128 * K, 192 * K, 256 * K, 384 * K, 512 * K, 768 * K, 1024 * K];

pub fn family(m: &Model) -> &str {
    if m.family.is_empty() { &m.name } else { &m.family }
}

fn same_kind(a: &Model, b: &Model) -> bool {
    family(a) == family(b) && a.quant == b.quant
}

/// One entry for each model and quantization, in the PC's order.
pub fn kinds(all: &[Model]) -> Vec<&Model> {
    let mut kinds: Vec<&Model> = vec![];
    for m in all {
        if !kinds.iter().any(|k| same_kind(k, m)) {
            kinds.push(m);
        }
    }
    kinds
}

/// The entries of this kind, the shortest context first.
pub fn forms<'a>(all: &'a [Model], kind: &Model) -> Vec<&'a Model> {
    let mut forms: Vec<_> = all.iter().filter(|m| same_kind(m, kind)).collect();
    forms.sort_by_key(|m| m.context);
    forms
}

/// The entry to load for a context: the shortest that is long enough.
pub fn form_for<'a>(forms: &[&'a Model], context: u64) -> Option<&'a Model> {
    forms.iter().find(|m| m.context >= context).or(forms.last()).copied()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Estimate {
    pub tok_s: f64,
    /// Seconds to read a context of that length from nothing.
    pub read: f64,
    pub vram_mib: f64,
    /// At this very length, not from others.
    pub measured: bool,
}

/// What to expect with the context full up to there. Between two measured lengths, the
/// time per token, the time to read and the memory are taken to grow evenly.
pub fn estimate(form: &Model, context: u64) -> Option<Estimate> {
    let mut known: Vec<_> = form.speeds.iter().filter(|s| s.tok_s > 0 && s.read_tok_s > 0).collect();
    known.sort_by_key(|s| s.context);
    let figures = |s: &fleet_common::api::Speed| {
        [1.0 / s.tok_s as f64, s.context as f64 / s.read_tok_s as f64, s.vram_mib as f64]
    };
    // The measured lengths leave some room for the answer, so "256K" was measured just below.
    let near = |s: u64| s.abs_diff(context) * 20 <= context;
    let (at, measured) = match known.iter().find(|s| near(s.context)) {
        Some(s) => (figures(s), true),
        None => {
            let after = known.iter().position(|s| s.context > context).unwrap_or(known.len());
            // Before the first or beyond the last, the nearest two show the way.
            let (a, b) = match known.len() {
                0 => return None,
                1 => (known[0], known[0]),
                n => (known[after.clamp(1, n - 1) - 1], known[after.clamp(1, n - 1)]),
            };
            let span = b.context.saturating_sub(a.context).max(1) as f64;
            let part = (context as f64 - a.context as f64) / span;
            let (from, to) = (figures(a), figures(b));
            let mix = |i: usize| (from[i] + (to[i] - from[i]) * part).max(0.0);
            ([mix(0), mix(1), mix(2)], false)
        }
    };
    (at[0] > 0.0).then(|| Estimate { tok_s: 1.0 / at[0], read: at[1], vram_mib: at[2], measured })
}

/// The lengths to choose from.
pub fn contexts(forms: &[&Model]) -> Vec<u64> {
    let most = forms.iter().map(|m| m.context).max().unwrap_or(0);
    let mut steps: Vec<u64> = STEPS.into_iter().filter(|s| *s < most).collect();
    steps.extend((most > 0).then_some(most));
    steps
}

/// Below this part of its best speed, a longer context is not recommended.
const SLOW: f64 = 0.5;

/// How fast it is with such a context, as a part of its best speed.
pub fn part_of_best(forms: &[&Model], context: u64) -> Option<f64> {
    let best = forms.iter().flat_map(|m| &m.speeds).map(|s| s.tok_s).max()? as f64;
    estimate(form_for(forms, context)?, context).map(|e| e.tok_s / best)
}

/// The longest context that keeps the speed; without measurements, the longest there is.
pub fn recommended(forms: &[&Model]) -> u64 {
    let steps = contexts(forms);
    let good = |c: &&u64| part_of_best(forms, **c).is_none_or(|part| part >= SLOW);
    steps.iter().take_while(good).last().or(steps.first()).copied().unwrap_or(0)
}

/// What the user asked for: an entry's name, or only the model's; and the context to use.
pub fn pick(all: &[Model], name: Option<&str>, context: Option<u64>) -> Option<(Model, u64)> {
    let kind = match name {
        Some(name) => all.iter().find(|m| m.name == name).or(all.iter().find(|m| family(m) == name))?,
        None => all.first()?,
    };
    let forms = forms(all, kind);
    let most = forms.last()?.context;
    let context = context.unwrap_or_else(|| recommended(&forms)).min(most);
    form_for(&forms, context).map(|m| (m.clone(), context))
}

/// "128K", or a number of tokens.
pub fn read_context(text: &str) -> Option<u64> {
    let (number, unit) = match text.to_uppercase() {
        t if t.ends_with('K') => (t[..t.len() - 1].to_string(), K),
        t if t.ends_with('M') => (t[..t.len() - 1].to_string(), K * K),
        t => (t, 1),
    };
    number.parse::<u64>().ok()?.checked_mul(unit).filter(|c| *c >= 16 * K)
}

pub fn show_context(context: u64) -> String {
    if context >= K * K && context.is_multiple_of(K * K) {
        format!("{}M", context / K / K)
    } else {
        format!("{}K", context / K)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fleet_common::api::Speed;

    fn form(quant: &str, context: u64, speeds: &[(u64, u32)]) -> Model {
        let speeds = speeds.iter().map(|&(c, tok_s)| Speed {
            context: c * K,
            tok_s,
            read_tok_s: 1000,
            vram_mib: 20_000 + c as i64 * 10,
        });
        Model {
            name: format!("m-{quant}-{context}"),
            family: "m".into(),
            quant: quant.into(),
            context: context * K,
            speeds: speeds.collect(),
            ..Model::default()
        }
    }

    #[test]
    fn forms_of_a_model() {
        let all = [
            form("q3", 256, &[]),
            form("q4", 128, &[]),
            form("q4", 64, &[]),
            Model { name: "other".into(), ..Model::default() },
        ];
        assert_eq!(kinds(&all).iter().map(|m| &m.name[..]).collect::<Vec<_>>(), ["m-q3-256", "m-q4-128", "other"]);
        let q4 = forms(&all, &all[1]);
        assert_eq!(contexts(&q4), [64 * K, 96 * K, 128 * K]);
        assert_eq!(form_for(&q4, 64 * K).unwrap().name, "m-q4-64");
        assert_eq!(form_for(&q4, 96 * K).unwrap().name, "m-q4-128");
        let pick = |name, context| pick(&all, name, context).map(|(m, c)| (m.name, c / K));
        assert_eq!(pick(None, None), Some(("m-q3-256".into(), 256)));
        assert_eq!(pick(Some("m"), Some(100 * K)), Some(("m-q3-256".into(), 100)));
        assert_eq!(pick(Some("m-q4-128"), Some(512 * K)), Some(("m-q4-128".into(), 128)));
        assert_eq!(pick(Some("m-q4-128"), Some(64 * K)), Some(("m-q4-64".into(), 64)));
        assert_eq!((pick(Some("x"), None), pick(Some("other"), None)), (None, Some(("other".into(), 0))));
    }

    #[test]
    fn estimates_lie_between_what_was_measured() {
        let m = form("q", 256, &[(4, 200), (64, 180), (128, 150), (255, 60)]);
        let e = estimate(&m, 96 * K).unwrap();
        assert!(!e.measured && e.tok_s > 150.0 && e.tok_s < 180.0 && (e.vram_mib - 20_960.0).abs() < 1.0, "{e:?}");
        assert!((e.read - 98.3).abs() < 0.1, "{e:?}");
        let e = estimate(&m, 256 * K).unwrap();
        assert!(e.measured && (e.tok_s - 60.0).abs() < 0.1);
        assert!(part_of_best(&[&m], 192 * K).unwrap() < 0.5);
        assert_eq!(recommended(&[&m]), 128 * K);
        assert_eq!(estimate(&form("q", 256, &[]), K), None);
        assert_eq!(recommended(&[&form("q", 256, &[])]), 256 * K);
    }

    #[test]
    fn lengths_as_people_write_them() {
        assert_eq!(
            (read_context("128k"), read_context("1M"), read_context("65536")),
            (Some(128 * K), Some(K * K), Some(64 * K))
        );
        assert_eq!((read_context("x"), read_context("12"), read_context("")), (None, None, None));
        assert_eq!((show_context(K * K), show_context(192 * K)), ("1M".into(), "192K".into()));
    }
}
