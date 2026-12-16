//! Import only bibliographic fields from a user-selected ESummary JSON file.
//! A PMC identifier says nothing about access rights or a paper's licence.
use super::*;

fn number(value: &str) -> Result<&str> {
    ensure!(
        (1..=20).contains(&value.len())
            && !value.starts_with('0')
            && value.as_bytes().iter().all(u8::is_ascii_digit),
        "invalid citation ID"
    );
    Ok(value)
}

fn list<'a>(row: &'a Json, key: &str) -> Result<&'a [Json]> {
    if row[key].is_null() {
        return Ok(&[]);
    }
    let entries = row[key].as_array().context("expected a citation list")?;
    ensure!(entries.len() <= 4096, "oversized citation list");
    Ok(entries)
}

fn assign<'a>(dest: &mut Option<&'a str>, value: &'a str) -> Result<()> {
    ensure!(
        dest.is_none_or(|prior| prior == value),
        "conflicting citation IDs"
    );
    *dest = Some(value);
    Ok(())
}

fn citation(uid: &str, row: &Json, pmc_source: bool) -> Result<(String, Json)> {
    ensure!(
        row.is_object()
            && row.get("error").is_none()
            && row.get("uid").is_none_or(|id| id.as_str() == Some(uid)),
        "missing or inconsistent citation"
    );
    let mut pmid = (!pmc_source).then_some(uid);
    let mut pmc = pmc_source.then_some(uid);
    let mut digital = None;
    for entry in list(row, "articleids")? {
        let id = &entry["value"];
        match entry["idtype"]
            .as_str()
            .context("missing citation ID type")?
        {
            "pubmed" | "pmid" => assign(&mut pmid, number(id.as_str().context("missing PMID")?)?)?,
            "pmc" | "pmcid" => {
                let raw = id.as_str().context("missing PMCID")?;
                assign(&mut pmc, number(raw.strip_prefix("PMC").unwrap_or(raw))?)?;
            }
            "doi" => assign(&mut digital, doi(id)?.context("missing DOI")?)?,
            _ => {}
        }
    }
    let key = match pmid {
        Some(id) => format!("PMID:{id}"),
        None => format!("PMC:{uid}"),
    };
    let names = list(row, "authors")?
        .iter()
        .map(|author| {
            let value = if author.is_string() {
                author
            } else {
                &author["name"]
            };
            optional_text(value)?
                .filter(|n| !n.trim().is_empty())
                .context("missing author name")
        })
        .collect::<Result<Vec<_>>>()?;
    let year = optional_text(&row["pubdate"])?
        .and_then(|text| text.trim_start().get(..4))
        .and_then(|n| n.parse::<u16>().ok())
        .filter(|&n| (1000..=9999).contains(&n));
    let journal = optional_text(&row["source"])?.or(optional_text(&row["fulljournalname"])?);
    let pmcid = pmc.map(|n| format!("PMC{n}"));
    // Preserve the earlier "pmc" field alongside the explicit citation key.
    let fields = json!({
        "title": optional_text(&row["title"])?,
        "journal": journal, "year": year, "authors": names,
        "doi": digital, "pmid": pmid, "pmcid": pmcid, "pmc": pmcid,
    });
    Ok((key, fields))
}

pub(super) fn summaries<'a>(provider: &str, value: &'a Json) -> Result<Hits<'a>> {
    let pmc_source = provider == "--pmc";
    let result = &value["result"];
    let uids = result["uids"]
        .as_array()
        .context("expected ESummary result.uids")?;
    ensure!(
        (1..=BATCH_LIMIT).contains(&uids.len()),
        "expected 1 to {BATCH_LIMIT} citations"
    );
    let mut ids = Vec::with_capacity(uids.len());
    let mut metadata = Mapping::new();
    for uid in uids {
        let uid = number(uid.as_str().context("expected a numeric UID string")?)?;
        let (id, fields) = citation(uid, &result[uid], pmc_source)?;
        ensure!(
            metadata
                .insert(id.as_str().into(), serde_yaml::to_value(fields)?)
                .is_none(),
            "duplicate search hit"
        );
        ids.push(Cow::Owned(id));
    }
    Ok(Hits {
        database: if pmc_source { "PMC" } else { "PubMed" },
        ids,
        metadata,
        // A summary page does not establish a search-wide total.
        total: &Json::Null,
    })
}
