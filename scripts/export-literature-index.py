#!/usr/bin/env python3
"""Build a local Fuzukue index using an explicitly trusted lit.py."""
import argparse
from collections.abc import Mapping
from contextlib import redirect_stderr, redirect_stdout
from datetime import date
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile
from urllib.parse import urlsplit
from uuid import uuid4

SUFFIX = ".fuzukue-literature.json"
CATALOG_LIMIT = 4 * 1024 * 1024
DETAIL_LIMIT = 512 * 1024
ENTRY_LIMIT = 20_000
BUCKET = 100
GROUPS = ("supports", "against", "null", "context")
CLASSES = {"common", "conditional", "conflict", "single", "gap"}
REVIEWS = {"pass", "findings", "stale"}
ORIGINAL_EXTS = {".pdf", ".txt", ".md", ".png", ".jpg", ".jpeg", ".gif", ".webp"}


class ExportError(Exception):
    pass


def relative(value):
    return isinstance(value, str) and len(value.encode()) <= 1024 and all(
        part and not part.startswith(".") and not part.endswith((" ", "."))
        and not any(char in '\\:?#%<>"|*' or ord(char) < 32 for char in part)
        for part in value.split("/")
    )


def local_path(root, value, extensions):
    if relative(value) and Path(value).suffix.lower() in extensions:
        path = root / value
        try:
            if path.resolve(strict=True) == path and path.is_file():
                return value
        except (OSError, RuntimeError):
            pass
    return None


def card_path(root, card, folder):
    try:
        name = (root / card.path).relative_to(root).as_posix()
    except ValueError:
        return None
    return local_path(root, name, {".md"}) if name.startswith(folder + "/") else None


def label(value, limit=512):
    if isinstance(value, date):
        value = value.isoformat()
    if isinstance(value, (list, tuple)):
        value = " / ".join(label(item) for item in value)
    if isinstance(value, int) and not isinstance(value, bool):
        value = str(value)
    return value.replace("\x00", "")[:limit] if isinstance(value, str) else ""


def mapping(value):
    return dict(value) if isinstance(value, Mapping) else {}


def keyed(value):
    if isinstance(value, (list, tuple)):
        return {item["id"]: item for item in value if isinstance(item, Mapping) and "id" in item}
    return mapping(value)


def identifier(value):
    if not isinstance(value, str) or not value or len(value.encode()) > 256 or any(
        ord(char) < 32 for char in value
    ):
        raise ExportError("An entry has an invalid identifier")
    return value


def field(data, *keys):
    return next((text for key in keys if (text := label(data.get(key)))), "")


def terms_url(value):
    text = label(value)
    try:
        url = urlsplit(text)
        if url.scheme in ("http", "https") and url.hostname and not (
            url.username or url.password or url.query or url.fragment
        ) and not any(char.isspace() or ord(char) < 32 for char in text):
            return text
    except ValueError:
        pass
    return ""


def source_info(root, sid, card, closure=None):
    fm = mapping(card.fm) if card is not None else {}
    extra = mapping(closure)
    originals = []
    for key in ("originals", "original", "local", "local_path", "pdf"):
        values = fm.get(key, ())
        if isinstance(values, str):
            values = [values]
        for value in values if isinstance(values, (list, tuple)) else ():
            if (path := local_path(root, value, ORIGINAL_EXTS)) and path not in originals:
                originals.append(path)
    if len(originals) > 32:
        raise ExportError("A source has more than 32 local originals")
    return {
        "id": sid, "title": field(fm, "title", "name") or sid,
        "card": card_path(root, card, "src") if card is not None else None,
        "originals": originals,
        "depth": field(extra, "depth") or field(fm, "depth"),
        "license": field(extra, "license") or field(fm, "license"),
        "terms_url": terms_url(extra.get("terms_url") or fm.get("terms_url")),
    }


def record_info(root, rid, record, sources, record_files):
    if record is None:
        return {"id": rid, "missing": True}
    sid = field(record, "src")
    record_file = record_files.get(rid)
    try:
        path = (root / record_file).relative_to(root).as_posix() if record_file else ""
    except (TypeError, ValueError):
        path = ""
    return {
        "id": rid, "source": sid, "source_info": sources.get(sid),
        "file": local_path(root, path, {".yaml", ".yml"}) if path.startswith("pool/records/") else None,
        "loc": field(record, "loc"), "about": field(record, "about"),
        "direction": field(record, "direction"),
        "conditions": field(record, "conditions", "condition"),
    }


def references(value):
    if isinstance(value, Mapping):
        value = [value] if "id" in value or "record" in value else list(value)
    if isinstance(value, str):
        value = [value]
    for item in value if isinstance(value, (list, tuple)) else ():
        entry = mapping(item)
        rid = entry.get("id", entry.get("record")) if entry else item
        if isinstance(rid, str) and rid:
            yield identifier(rid), field(entry, "conditions", "condition")


def markdown_body(path):
    with path.open("rb") as handle:
        raw = handle.read(DETAIL_LIMIT + 1)
    if len(raw) > DETAIL_LIMIT:
        raise ExportError("A claim card exceeds the detail size limit")
    text = raw.decode("utf-8-sig")
    lines = text.splitlines(keepends=True)
    if lines and lines[0].strip() == "---":
        end = next((i for i, line in enumerate(lines[1:], 1) if line.strip() in ("---", "...")), None)
        if end is not None:
            return "".join(lines[end + 1:])
    return text


def index_entries(lit, project, root):
    records = keyed(project.records)
    record_files = mapping(project.record_file)
    searches = keyed(project.searches)
    sources = {identifier(sid): source_info(root, sid, card)
               for sid, card in project.sources.items()}
    claims = project.claims
    reviews = mapping(lit.review_state(project)) if claims else {}
    for cid, card in sorted(claims.items()):
        cid = identifier(cid)
        fm = mapping(card.fm)
        classification = lit.classify(project, card.fm)
        if classification not in CLASSES:
            raise ExportError("Unknown claim classification")
        review = reviews.get(cid)
        if review is not None and review not in REVIEWS:
            raise ExportError("Unknown review state")
        closure = mapping(lit.closure(project, cid))
        closure_records = keyed(closure.get("records"))
        closure_sources = {
            sid: source_info(root, identifier(sid), project.sources.get(sid), info)
            for sid, info in keyed(closure.get("sources")).items()
        }
        groups = {}
        for name in GROUPS:
            groups[name] = []
            for rid, condition in references(fm.get(name)):
                record = records.get(rid)
                extra = mapping(closure_records.get(rid))
                merged = mapping(record) | extra if record is not None else None
                sid = field(merged or {}, "src")
                selected_sources = closure_sources if sid in closure_sources else sources
                evidence = record_info(root, rid, merged, selected_sources, record_files)
                if condition:
                    evidence["group_conditions"] = condition
                groups[name].append(evidence)
        search_details = []
        search_closure = closure.get("searches")
        found_searches = keyed(search_closure)
        if isinstance(search_closure, (list, tuple)):
            found_searches = {sid: {} for sid in search_closure if isinstance(sid, str)} | found_searches
        for sid, info in found_searches.items():
            original = searches.get(sid)
            data = mapping(original.fm if hasattr(original, "fm") else original) | mapping(info)
            search_details.append({
                "id": identifier(sid), "date": field(data, "date", "searched_at"),
                "hits": field(data, "hits"), "screened": field(data, "screened"),
            })
        path = card_path(root, card, "pool/claims")
        title = field(fm, "title", "claim", "statement") or cid
        conditions = field(fm, "conditions", "condition", "scope")
        keywords = " ".join(filter(None, [conditions, field(fm, "tags", "keywords"),
            *(item["id"] for group in groups.values() for item in group),
            *(item.get("source", "") for group in groups.values() for item in group)]))
        yield {"id": cid, "kind": "claim", "title": title, "class": classification,
               "review": review, "search": keywords[:768]}, {
            "id": cid, "card": path, "body": markdown_body(root / path) if path else "",
            "conditions": conditions, "groups": groups, "searches": search_details,
        }
    for sid, info in sorted(sources.items()):
        yield {"id": sid, "kind": "source", "title": info["title"],
               "search": field(mapping(project.sources[sid].fm), "tags", "keywords", "author")}, {
            "id": sid, "source_info": info,
        }
    for rid, record in sorted(records.items()):
        rid = identifier(rid)
        info = record_info(root, rid, mapping(record), sources, record_files)
        yield {"id": rid, "kind": "record", "title": info["about"] or rid,
               "search": " ".join(info[key] for key in ("source", "loc", "direction", "conditions"))[:768]}, {
            "id": rid, "record": info,
        }


def snapshot(root):
    """Fingerprint authoritative text inputs across the export."""
    paths = set(root.glob("*.toml"))
    for folder, patterns in (
        ("src", ("*.md",)), ("pool/claims", ("*.md",)),
        ("pool/records", ("*.yaml", "*.yml")), ("pool/searches", ("*.yaml", "*.yml", "*.md")),
        ("searches", ("*.yaml", "*.yml", "*.md")),
    ):
        parent = root / folder
        if parent.resolve() == parent:
            for pattern in patterns:
                paths.update(parent.rglob(pattern))
    state = {}
    for path in sorted(paths):
        if path.resolve() != path or not path.is_file():
            continue
        with path.open("rb") as handle:
            digest = hashlib.sha256()
            for chunk in iter(lambda: handle.read(65536), b""):
                digest.update(chunk)
        stat = path.stat()
        state[path.relative_to(root)] = (digest.digest(), stat.st_mtime_ns, stat.st_ino)
    return state


def load_trusted(path):
    spec = importlib.util.spec_from_file_location("_fuzukue_literature_export", path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    old = sys.dont_write_bytecode
    try:
        sys.dont_write_bytecode = True
        # Compile the selected source directly.
        exec(compile(path.read_bytes(), str(path), "exec"), module.__dict__)
        return module
    finally:
        sys.dont_write_bytecode = old
        sys.modules.pop(spec.name, None)


def write_json(path, data, limit):
    raw = json.dumps(data, ensure_ascii=False, separators=(",", ":"), allow_nan=False).encode()
    if len(raw) > limit:
        raise ExportError("A catalogue or detail exceeds the index size limit")
    with path.open("xb") as handle:
        os.fchmod(handle.fileno(), 0o600)
        handle.write(raw)


def export(root, trusted):
    root = root.resolve(strict=True)
    trusted = trusted.resolve(strict=True)
    if not root.is_dir() or not relative(root.name) or trusted.suffix != ".py" or not trusted.is_file():
        raise ExportError("Choose a project directory and an explicit trusted Python file")
    manifest = root.with_name(root.name + SUFFIX)
    if manifest.exists() or manifest.is_symlink():
        if manifest.is_symlink() or not manifest.is_file() or manifest.stat().st_size > CATALOG_LIMIT:
            raise ExportError("The manifest destination is occupied")
        try:
            previous = json.loads(manifest.read_bytes())
        except (ValueError, UnicodeError) as error:
            raise ExportError("The manifest destination is occupied") from error
        if not isinstance(previous, dict) or previous.get("format") != "fuzukue-literature":
            raise ExportError("The manifest destination is occupied")

    before = snapshot(root)
    lit = load_trusted(trusted)
    project = lit.Project(root)
    generation = uuid4().hex
    staging = Path(tempfile.mkdtemp(prefix=".literature-", dir=root.parent))
    published = root.with_name(f"{root.name}.literature-{generation}")
    try:
        detail_folder = staging / "details"
        detail_folder.mkdir(mode=0o700)
        entries = []
        for index, (summary, detail) in enumerate(index_entries(lit, project, root)):
            if index >= ENTRY_LIMIT:
                raise ExportError("The catalogue exceeds the entry limit")
            bucket = detail_folder / str(index // BUCKET)
            if index % BUCKET == 0:
                bucket.mkdir(mode=0o700)
            detail["kind"] = summary["kind"]
            write_json(bucket / f"{index}.json", detail, DETAIL_LIMIT)
            entries.append(summary)
        write_json(staging / "manifest.json", {
            "format": "fuzukue-literature", "version": 1, "generation": generation,
            "title": field(mapping(mapping(project.cfg).get("project")), "title") or root.name,
            "entries": entries,
        }, CATALOG_LIMIT)
        if snapshot(root) != before:
            raise ExportError("Authoritative files changed during export; retry")
        detail_folder.rename(published)
        try:
            os.replace(staging / "manifest.json", manifest)
        except OSError:
            shutil.rmtree(published)
            raise
    finally:
        shutil.rmtree(staging)
    return manifest.name


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--project-root", type=Path, required=True)
    parser.add_argument("--trusted-lit", type=Path, required=True)
    args = parser.parse_args()
    try:
        with open(os.devnull, "w") as quiet, redirect_stdout(quiet), redirect_stderr(quiet):
            name = export(args.project_root, args.trusted_lit)
        print(name)
    except ExportError as error:
        parser.exit(1, f"Literature export failed: {error}\n")
    except Exception:
        parser.exit(1, "Literature export failed: check the trusted module, input and output permissions.\n")


if __name__ == "__main__":
    main()
