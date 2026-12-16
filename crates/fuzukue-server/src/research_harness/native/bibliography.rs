//! Explicit single-page bibliography download. Never called from check, watch,
//! preview, worker setup or batch reads. Only the user-provided query leaves.
//! No automatic pagination, API credentials, retries, or full text.
use super::*;
use anyhow::ensure;
use serde_json::json;
use std::io::Read;
use std::time::Duration;

const HELP: &str = "fetch crossref|openalex --query TEXT --out NAME [--limit 1..100] [--online]";
const LIMIT: u64 = 4 * 1024 * 1024;

fn endpoint(provider: &str, query: &str, limit: usize) -> Result<url::Url> {
    ensure!(
        !query.trim().is_empty() && query.len() <= 1024 && !query.chars().any(char::is_control),
        "invalid bibliography query"
    );
    ensure!((1..=100).contains(&limit), "expected 1 to 100 results");
    let (host, search, count, fields) = match provider {
        "crossref" => (
            "https://api.crossref.org/works",
            "query.bibliographic",
            "rows",
            "DOI,title,issued,license",
        ),
        "openalex" => (
            "https://api.openalex.org/works",
            "search",
            "per_page",
            "id,display_name,doi,publication_year,open_access,best_oa_location,primary_location",
        ),
        _ => bail!("expected crossref or openalex"),
    };
    let mut endpoint = url::Url::parse(host)?;
    endpoint
        .query_pairs_mut()
        .append_pair(search, query)
        .append_pair(count, &limit.to_string())
        .append_pair("select", fields);
    Ok(endpoint)
}

fn download(endpoint: &url::Url) -> Result<Vec<u8>> {
    // Neither URL (query) nor server response (untrusted) belongs in errors.
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .https_only(true)
        .timeout_connect(Duration::from_secs(5))
        .timeout(Duration::from_secs(20))
        .build();
    let response = match agent
        .get(endpoint.as_str())
        .set("Accept", "application/json")
        .set(
            "User-Agent",
            concat!("Fuzukue-Bibliography/", env!("CARGO_PKG_VERSION")),
        )
        .call()
    {
        Ok(response) => response,
        Err(ureq::Error::Status(status, _)) => bail!("bibliography service returned HTTP {status}"),
        Err(_) => bail!("bibliography service unavailable"),
    };
    ensure!(
        response.status() == 200
            && response
                .content_type()
                .eq_ignore_ascii_case("application/json"),
        "expected JSON from bibliography service"
    );
    let mut raw = Vec::new();
    response
        .into_reader()
        .take(LIMIT + 1)
        .read_to_end(&mut raw)
        .map_err(|_| anyhow::anyhow!("incomplete bibliography response"))?;
    ensure!(
        raw.len() as u64 <= LIMIT,
        "bibliography response exceeds 4 MiB"
    );
    Ok(raw)
}

pub(super) fn run(root: Option<&Path>, args: &[&str]) -> Result<i32> {
    run_with(root, args, download)
}

fn run_with(
    root: Option<&Path>,
    args: &[&str],
    get: impl FnOnce(&url::Url) -> Result<Vec<u8>>,
) -> Result<i32> {
    let spec = Spec::new(HELP, 1, 1, &["--query", "--limit", "--out"], &["--online"]);
    let Some(args) = spec.parse(args)? else {
        println!("{HELP}\nDefault is offline. --online sends the query and creates NAME.json under the explicit root.");
        return Ok(0);
    };
    let provider = args.pos[0];
    let query = args.get("--query").context("missing --query")?;
    let limit = args.get("--limit").unwrap_or("10").parse::<usize>()?;
    let endpoint = endpoint(provider, query, limit)?;
    let name = args.get("--out").context("missing --out")?;
    ensure!(
        (1..=64).contains(&name.len())
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
        "expected an output name without directory or extension"
    );
    let root = root.context("fetch requires an explicit --root")?;
    let path = root.join(format!("{name}.json"));
    ensure!(
        matches!(fs::symlink_metadata(&path),Err(ref e) if e.kind()==io::ErrorKind::NotFound),
        "output exists or is inaccessible"
    );
    // Use the same component-by-component no-symlink checks as import.
    fuzukue_cards::literature::Harness::load(root)?;
    if !args.flags.contains("--online") {
        println!(
            "{}",
            json!({"online":false,"provider":provider,"limit":limit,"query_bytes":query.len(),"file":format!("{name}.json")})
        );
        return Ok(0);
    }
    let bytes = get(&endpoint)?;
    let raw = std::str::from_utf8(&bytes).context("expected UTF-8 bibliography")?;
    let hits = fuzukue_cards::literature::validate_response(root, &format!("--{provider}"), raw)
        .map_err(|_| anyhow::anyhow!("missing or invalid bibliography results"))?;
    ensure!(hits <= limit, "unexpected number of results");
    let mut file = tempfile::NamedTempFile::new_in(root)?;
    file.write_all(&bytes)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(&path)?;
    println!(
        "{}",
        json!({"online":true,"provider":provider,"hits":hits,"file":format!("{name}.json"),"sha256":hash(&bytes)})
    );
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn offline_by_default_then_one_bounded_importable_page() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        fs::write(root.join("harness.toml"),"[project]\ntitle = 'Test'\n")?;
        let args = [
            "openalex",
            "--query",
            "月&api_key=X",
            "--limit",
            "1",
            "--out",
            "example",
            "--online",
        ];
        let file = root.join("example.json");
        run_with(Some(&root), &args[..7], |_| panic!("offline"))?;
        assert!(!file.exists());
        for raw in [
            r#"{"results":[{"id":"W1"},{"id":"W2"}]}"#,
            r#"{"results":[]}"#,
            r#"{"results":[{"id":"W1","id":"W2"}]}"#,
        ] {
            assert!(run_with(Some(&root), &args, |_| Ok(raw.as_bytes().to_vec())).is_err());
            assert!(!file.exists());
        }
        let raw = br#"{"results":[{"id":"W123"}]}"#;
        run_with(Some(&root), &args, |url| {
            assert_eq!(url.host_str(), Some("api.openalex.org"));
            assert_eq!(url.query_pairs().count(), 3);
            assert_eq!(url.query_pairs().next().unwrap().1, args[2]);
            Ok(raw.to_vec())
        })?;
        assert!(run_with(Some(&root), &args, |_| panic!("occupied")).is_err());
        assert_eq!(fs::read(&file)?, raw);
        assert!(run_with(
            Some(&root),
            &["crossref", "--query", "x", "--out", "../x", "--online"],
            |_| panic!()
        )
        .is_err());
        assert!(endpoint("https://other.invalid", "x", 1).is_err());
        assert!(endpoint("openalex", "x", 101).is_err());
        Ok(())
    }
}
