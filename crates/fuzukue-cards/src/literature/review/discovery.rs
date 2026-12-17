//! Scan each local entry with one vocabulary and evaluate all routes against its matches.
use super::*;
use std::rc::Rc;

mod evidence;
mod matching;

use evidence::{citation, doi, locations, Citation, Screening};
pub(super) use evidence::{listed_id, scan_location, Listings};
use matching::Reasons;
pub(super) use matching::{expression, normalize, text_values, Matcher};

pub(super) const DEFAULT_LIMIT: usize = 20;

pub(super) fn parse_limit(value: &str) -> Result<usize> {
    const MESSAGE: &str = "expected --limit from 1 to 200";
    let limit = value.parse().context(MESSAGE)?;
    ensure!((1..=200).contains(&limit), "{MESSAGE}");
    Ok(limit)
}

pub(super) type LeadFinder = fn(&Mapping, Option<&Mapping>, &str, &Json) -> Json;

pub(super) struct ItemMatches<'a> {
    pub ids: BTreeSet<&'a str>,
    pub by_source: BTreeMap<&'a str, Vec<&'a str>>,
    pub group: &'a str,
    pub term: &'a str,
}

impl<'a> ItemMatches<'a> {
    fn ids(&self, fields: &'a Mapping, source_id: Option<&str>) -> BTreeSet<&'a str> {
        let linked = [
            Some(fields),
            fields.get("about").and_then(Value::as_mapping),
            fields.get("scope").and_then(Value::as_mapping),
        ]
        .into_iter()
        .flatten()
        .flat_map(|fields| {
            ["item", "items"]
                .into_iter()
                .flat_map(|key| text_values(fields.get(key)))
        })
        .filter(|id| self.ids.contains(id));
        linked
            .chain(
                source_id
                    .and_then(|id| self.by_source.get(id))
                    .into_iter()
                    .flatten()
                    .copied(),
            )
            .collect()
    }
}

pub(super) struct Route<'a> {
    id: &'a str,
    label: &'a str,
    hint: &'a str,
    all: Vec<&'a str>,
    exclude: Vec<Vec<&'a str>>,
    total: usize,
    ranked: [Vec<(usize, Rc<Json>)>; 3],
}

impl<'a> Route<'a> {
    pub(super) fn new(
        id: &'a str,
        label: &'a str,
        hint: &'a str,
        all: Vec<&'a str>,
        exclude: Vec<Vec<&'a str>>,
    ) -> Self {
        Self {
            id,
            label,
            hint,
            all,
            exclude,
            total: 0,
            ranked: Default::default(),
        }
    }

    fn matches(&self, reasons: &Reasons<'_>) -> bool {
        let all_present = |groups: &[&str]| groups.iter().all(|group| reasons.contains_key(group));
        all_present(&self.all) && !self.exclude.iter().any(|groups| all_present(groups))
    }

    fn render(self, limit: usize, mut mark_returned: impl FnMut(usize, &Json)) -> Json {
        let candidates: Vec<_> = self
            .ranked
            .into_iter()
            .flatten()
            .take(limit)
            .map(|(index, row)| {
                mark_returned(index, &row);
                Rc::unwrap_or_clone(row)
            })
            .collect();
        json!({
            "id": self.id, "label": self.label, "total": self.total,
            "returned": candidates.len(), "truncated": self.total > candidates.len(),
            "candidates": candidates,
            "next_search_hint": (self.total == 0).then_some(self.hint),
        })
    }
}

pub(super) struct Bibliography<'a> {
    pub route: Route<'a>,
    pub references: Listings,
    pub match_field: &'static str,
}

pub(super) struct BibliographyReport {
    pub route: Json,
    pub references: Listings,
    pub missing: Vec<String>,
}

pub(super) struct Discovery<'a> {
    routes: Vec<Route<'a>>,
    limit: usize,
    bibliography: Option<Bibliography<'a>>,
    index: usize,
}

impl<'a> Discovery<'a> {
    pub(super) fn new(
        routes: Vec<Route<'a>>,
        limit: usize,
        bibliography: Option<Bibliography<'a>>,
    ) -> Self {
        Self {
            routes,
            limit,
            bibliography,
            index: 0,
        }
    }

    pub(super) fn scan(
        &mut self,
        h: &'a Harness,
        matcher: &Matcher<'a>,
        items: Option<&ItemMatches<'a>>,
        leads: Option<LeadFinder>,
    ) {
        let mut visit = |kind,
                         id: &str,
                         fields: &'a Mapping,
                         body: &str,
                         source_ids: BTreeSet<&str>,
                         record_ids: BTreeSet<&str>| {
            let mut reasons = Reasons::new();
            matcher.fields(fields, &mut reasons);
            matcher.scan(body, &mut reasons);
            if let Some(value) = fields.get("value") {
                for text in [value.as_str(), value.get("text").and_then(Value::as_str)]
                    .into_iter()
                    .flatten()
                {
                    matcher.scan(text, &mut reasons);
                }
            }
            let item_ids = items.map_or_else(BTreeSet::new, |items| {
                let ids = items.ids(fields, (kind == "source").then_some(id));
                if !ids.is_empty() {
                    reasons.entry(items.group).or_default().insert(items.term);
                }
                ids
            });
            self.push(
                reasons,
                None,
                || {
                    let source = source_ids
                        .first()
                        .filter(|_| source_ids.len() == 1)
                        .and_then(|id| h.sources.get(*id))
                        .map(|card| &card.metadata.fields);
                    citation(fields, None, source)
                },
                || {
                    let locations = locations(fields, None);
                    let mut row = json!({
                        "kind": kind, "id": id, "source_ids": source_ids, "record_ids": record_ids,
                        "item_ids": item_ids, "locations": locations,
                    });
                    if let Some(leads) = leads {
                        row["leads"] = leads(fields, None, body, &locations);
                    }
                    row
                },
            );
        };
        // Each record ID identifies a distinct entry, including experiments from the same paper.
        for (id, record) in &h.records {
            visit(
                "record",
                id,
                &record.fields,
                "",
                text_values(record.fields.get("src")).collect(),
                BTreeSet::new(),
            );
        }
        for (id, card) in &h.sources {
            visit(
                "source",
                id,
                &card.metadata.fields,
                &card.body,
                BTreeSet::from([id.as_str()]),
                BTreeSet::new(),
            );
        }
        for (id, claim) in &h.claims {
            let record_ids: BTreeSet<_> = h.statuses[id].groups.iter().map(|(_, id)| id).collect();
            let source_ids = record_ids
                .iter()
                .filter_map(|id| h.records.get(*id))
                .flat_map(|r| text_values(r.fields.get("src")))
                .collect();
            visit(
                "claim",
                id,
                &claim.metadata.fields,
                &claim.body,
                source_ids,
                record_ids,
            );
        }
        self.scan_ledger(h, matcher, leads);
    }

    pub(super) fn finish(mut self) -> (Json, Option<BibliographyReport>) {
        let mut returned = BTreeSet::new();
        let mut render = |route: Route<'_>| {
            route.render(self.limit, |index, row| {
                // An entry returned by multiple routes still counts once in the bibliography.
                if let Some(bibliography) = &mut self.bibliography {
                    if returned.insert(index) {
                        for id in row[bibliography.match_field].as_object().unwrap().keys() {
                            bibliography.references.get_mut(id).unwrap().mark_returned();
                        }
                    }
                }
            })
        };
        let routes: Vec<_> = self.routes.into_iter().map(&mut render).collect();
        let bibliography = self.bibliography.take().map(|mut bibliography| {
            let route = bibliography.route.render(self.limit, |_, row| {
                // This route contains only entries absent from all keyword routes.
                for id in row[bibliography.match_field].as_object().unwrap().keys() {
                    bibliography.references.get_mut(id).unwrap().mark_returned();
                }
            });
            let missing = bibliography
                .references
                .iter()
                .filter(|(_, listing)| listing.missing())
                .map(|(id, _)| id.clone())
                .collect();
            BibliographyReport {
                route,
                references: bibliography.references,
                missing,
            }
        });
        (
            json!({"version": 1, "limit_per_route": self.limit, "routes": routes}),
            bibliography,
        )
    }

    fn push<'row>(
        &mut self,
        reasons: Reasons<'_>,
        screening: Option<Screening>,
        citation: impl FnOnce() -> Citation<'row>,
        row: impl FnOnce() -> Json,
    ) {
        let mut selected = self
            .routes
            .iter_mut()
            .filter(|route| route.matches(&reasons))
            .peekable();
        let keyword_match = selected.peek().is_some();
        let citation = LazyLock::new(citation);
        let mut matches = BTreeMap::new();
        let mut rank = 1;
        let mut match_field = None;
        if let Some(bibliography) = &mut self.bibliography {
            match_field = Some(bibliography.match_field);
            if !bibliography.references.is_empty() {
                matches =
                    citation.exact_matches(&mut bibliography.references, keyword_match, screening);
                rank = if screening.is_some_and(Screening::deferred) {
                    2
                } else if matches.is_empty() {
                    1
                } else {
                    0
                };
            }
        }
        if !keyword_match && matches.is_empty() {
            return;
        }
        self.index += 1;
        // Keep bounded prefixes of each priority group. Render a row only if a route retains it.
        let result = LazyLock::new(|| {
            let mut result = row();
            result["citation"] = json!(&*citation);
            if let Some(field) = match_field {
                result[field] = json!(matches);
            }
            result["matched"] = json!(&reasons);
            result["candidate_only"] = json!(true);
            Rc::new(result)
        });
        let bibliography_only = self
            .bibliography
            .as_mut()
            .filter(|_| !keyword_match)
            .map(|bibliography| &mut bibliography.route);
        for route in selected.chain(bibliography_only) {
            route.total += 1;
            if route.ranked[..=rank].iter().map(Vec::len).sum::<usize>() < self.limit {
                route.ranked[rank].push((self.index, Rc::clone(&result)));
            }
        }
    }

    fn scan_ledger(&mut self, h: &Harness, matcher: &Matcher<'_>, leads: Option<LeadFinder>) {
        let requested: BTreeSet<_> = self
            .bibliography
            .iter()
            .flat_map(|b| b.references.keys().cloned())
            .collect();
        let empty = Mapping::new();
        for (search_id, search) in &h.searches {
            let metadata = search.fields.get("hits").and_then(Value::as_mapping);
            let decisions = search.fields.get("decisions").and_then(Value::as_mapping);
            let mut seen = BTreeSet::new();
            let mut visit = |id: &str, inline: Option<&Mapping>| {
                if seen.contains(id) {
                    return;
                }
                let saved = metadata
                    .and_then(|rows| rows.get(id))
                    .and_then(Value::as_mapping);
                let primary = saved.or(inline).unwrap_or(&empty);
                let fallback = inline.filter(|_| saved.is_some());
                let mut reasons = Reasons::new();
                matcher.fields(primary, &mut reasons);
                if let Some(fallback) = fallback {
                    matcher.fields(fallback, &mut reasons);
                }
                if requested.is_empty() && reasons.is_empty() {
                    return;
                }
                seen.insert(id.to_owned());
                let state = Screening::from_choices([
                    decisions.and_then(|rows| rows.get(id)),
                    inline.and_then(|row| row.get("decisions")),
                    saved.and_then(|row| row.get("decisions")),
                ]);
                self.push(
                    reasons,
                    Some(state),
                    || citation(primary, Some(id), fallback),
                    || {
                        let locations = locations(primary, fallback);
                        let mut row = json!({
                            "kind": "ledger_hit", "id": id, "search_id": search_id,
                            "search_source_id": string(search.fields.get("src")),
                            "screening": state, "locations": locations,
                        });
                        if let Some(leads) = leads {
                            row["leads"] = leads(primary, fallback, "", &locations);
                        }
                        row
                    },
                );
            };
            let mut bare = BTreeSet::new();
            if let Some(raw) = ledger::ids(h, search) {
                let mut previous = "";
                // Match the canonical ledger line separators for inline hit metadata.
                for line in raw.split([
                    '\r', '\n', '\x0b', '\x0c', '\x1c', '\x1d', '\x1e', '\u{85}', '\u{2028}',
                    '\u{2029}',
                ]) {
                    let line = line.trim_matches(space);
                    if line.is_empty() || line == previous {
                        continue;
                    }
                    previous = line;
                    if line.starts_with('{') {
                        if let Ok(inline) = serde_json::from_str::<Mapping>(line) {
                            match inline.get("id") {
                                Some(Value::String(id)) => visit(id, Some(&inline)),
                                Some(Value::Number(id)) => visit(&id.to_string(), Some(&inline)),
                                _ => {}
                            }
                        }
                    } else if !requested.is_empty()
                        && line.len() <= 540
                        && listed_id(line)
                            .or_else(|| doi(line))
                            .is_some_and(|id| requested.contains(&id))
                    {
                        bare.insert(line);
                    }
                }
            }
            for id in metadata
                .into_iter()
                .flat_map(Mapping::keys)
                .filter_map(Value::as_str)
                .chain(bare)
            {
                visit(id, None);
            }
        }
    }
}
