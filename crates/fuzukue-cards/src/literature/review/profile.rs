//! Bounded, data-only vocabulary and routes selected by the caller.
use super::{discovery::*, *};

const USAGE: &str = "expected discover --profile FILE [--limit N]";
const PROFILE_BYTES: usize = 16 * 1024;
const MAX_GROUPS: usize = 16;
const MAX_TERMS: usize = 128;
const MAX_ROUTES: usize = 8;
const MAX_EXCLUSIONS: usize = 8;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    version: u32,
    groups: Vec<Group>,
    routes: Vec<Rule>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Group {
    id: String,
    terms: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    id: String,
    label: String,
    next_search_hint: String,
    all: Vec<String>,
    #[serde(default)]
    exclude: Vec<Vec<String>>,
}

impl Profile {
    fn read(input: &mut Input<'_>, name: &str) -> Result<Self> {
        ensure!(
            index::relative(name),
            "expected a corpus-relative profile file"
        );
        let raw = input.read(Path::new(name))?;
        ensure!(
            raw.len() <= PROFILE_BYTES,
            "profile exceeds {PROFILE_BYTES} bytes"
        );
        let profile: Self = serde_json::from_str(&raw).map_err(|error| {
            anyhow::anyhow!(
                "invalid discovery profile at line {}, column {}",
                error.line(),
                error.column()
            )
        })?;
        profile.validate()?;
        Ok(profile)
    }

    fn validate(&self) -> Result<()> {
        ensure!(self.version == 1, "expected discovery profile version 1");
        ensure!(
            (1..=MAX_GROUPS).contains(&self.groups.len())
                && (1..=MAX_ROUTES).contains(&self.routes.len()),
            "expected 1 to {MAX_GROUPS} vocabulary groups and 1 to {MAX_ROUTES} routes"
        );
        let mut groups = BTreeSet::new();
        let mut term_count = 0;
        for group in &self.groups {
            ensure!(
                valid_id(&group.id) && groups.insert(group.id.as_str()),
                "invalid or duplicate group ID"
            );
            ensure!(
                !group.terms.is_empty(),
                "each group requires at least one term"
            );
            term_count += group.terms.len();
            ensure!(term_count <= MAX_TERMS, "profile exceeds {MAX_TERMS} terms");
            let mut terms = BTreeSet::new();
            for term in &group.terms {
                ensure!(
                    display_text(term, 128)
                        && term.chars().any(char::is_alphanumeric)
                        && terms.insert(term),
                    "invalid or duplicate vocabulary term"
                );
            }
        }

        let mut route_ids = BTreeSet::new();
        for route in &self.routes {
            ensure!(
                valid_id(&route.id)
                    && route_ids.insert(&route.id)
                    && display_text(&route.label, 128)
                    && display_text(&route.next_search_hint, 256),
                "invalid or duplicate route ID, label or hint"
            );
            ensure!(
                route.exclude.len() <= MAX_EXCLUSIONS,
                "route exceeds {MAX_EXCLUSIONS} exclusions"
            );
            for clause in std::iter::once(&route.all).chain(&route.exclude) {
                let mut referenced = BTreeSet::new();
                ensure!(
                    !clause.is_empty()
                        && clause
                            .iter()
                            .all(|id| groups.contains(id.as_str()) && referenced.insert(id)),
                    "route clauses require distinct, defined group IDs"
                );
            }
        }
        Ok(())
    }
}

fn valid_id(id: &str) -> bool {
    id.len() <= 48
        && id.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn display_text(text: &str, limit: usize) -> bool {
    !text.is_empty()
        && text == text.trim()
        && text.len() <= limit
        && !text.chars().any(char::is_control)
}

pub(super) fn run(root: &Path, args: &[String]) -> Result<Json> {
    ensure!(matches!(args.len(), 2 | 4), "{USAGE}");
    let mut profile = None;
    let mut limit = None;
    for pair in args.chunks_exact(2) {
        match pair[0].as_str() {
            "--profile" if profile.is_none() => profile = Some(pair[1].as_str()),
            "--limit" if limit.is_none() => limit = Some(parse_limit(&pair[1])?),
            _ => bail!("{USAGE}"),
        }
    }
    let mut input = Input::new(root)?;
    let profile = Profile::read(&mut input, profile.context(USAGE)?)?;
    let matcher = Matcher::new(profile.groups.iter().flat_map(|group| {
        group
            .terms
            .iter()
            .map(|term| (group.id.as_str(), term.as_str(), false))
    }))?;
    let routes = profile
        .routes
        .iter()
        .map(|route| {
            Route::new(
                &route.id,
                &route.label,
                &route.next_search_hint,
                route.all.iter().map(String::as_str).collect(),
                route
                    .exclude
                    .iter()
                    .map(|ids| ids.iter().map(String::as_str).collect())
                    .collect(),
            )
        })
        .collect();
    let h = Harness::load_input(&mut input, &BTreeMap::new())?;
    let mut discovery = Discovery::new(routes, limit.unwrap_or(DEFAULT_LIMIT), None);
    discovery.scan(&h, &matcher, None, None);
    Ok(discovery.finish().0)
}
