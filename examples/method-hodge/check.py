#!/usr/bin/env python3
"""Verify the Hodge reference example with the Python standard library."""

import argparse
from dataclasses import dataclass
from fractions import Fraction
from itertools import combinations, product
import math
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from time import perf_counter


ROOT = Path(__file__).resolve().parent
FIXTURE = ROOT / "cases.tsv"
TOL = 5e-12
COMPONENTS = ("exact", "coexact", "harmonic")


@dataclass(frozen=True)
class Case:
    flow: list
    rows: list
    columns: list


@dataclass(frozen=True)
class Result:
    status: str
    dimensions: tuple = ()
    components: tuple = ()


def require(condition, message):
    if not condition:
        raise ValueError(message)


def records(lines):
    rows = {}
    for line in lines:
        if not line or line.startswith("#"):
            continue
        case_id, *fields = line.split("\t")
        require(case_id and case_id not in rows, f"missing or duplicate case ID {case_id!r}")
        rows[case_id] = fields
    return rows


def vector(field, convert):
    return [] if field == "-" else [convert(token) for token in field.split(",")]


def read_cases():
    cases = {}
    for case_id, fields in records(FIXTURE.read_text(encoding="utf-8").splitlines()).items():
        v, e, f, b1, b2, flow = fields
        n0, n1, n2 = int(v), int(e), int(f)
        b1, b2, flow = vector(b1, int), vector(b2, int), vector(flow, Fraction)
        require((len(b1), len(b2), len(flow)) == (n0 * n1, n1 * n2, n1), f"{case_id}: input shape")
        rows = [[b1[i * n1 + j] for j in range(n1)] for i in range(n0)]
        columns = [[b2[i * n2 + j] for i in range(n1)] for j in range(n2)]
        cases[case_id] = Case(flow, rows, columns)
    return cases


def read_results(lines, cases, convert):
    rows = records(lines)
    require(rows.keys() == cases.keys(), f"case IDs differ: {sorted(rows.keys() ^ cases.keys())}")
    results = {}
    for case_id, fields in rows.items():
        status, *data = fields
        if status == "ok":
            require(len(data) == 4, f"{case_id}: expected dimensions and three components")
            dimensions = tuple(vector(data[0], int))
            components = tuple(vector(field, convert) for field in data[1:])
            require(len(dimensions) == 3 and all(d >= 0 for d in dimensions), f"{case_id}: dimensions")
            require(all(len(part) == len(cases[case_id].flow) for part in components),
                    f"{case_id}: component size")
            results[case_id] = Result(status, dimensions, components)
        else:
            require(status in {"invalid-chain", "ambiguous-rank"} and not data, f"{case_id}: {fields!r}")
            results[case_id] = Result(status)
    return results


def exact_dot(left, right):
    return sum(a * b for a, b in zip(left, right))


def exact_rank(vectors, width):
    """Find the exact rank by rational row elimination, independent of the ports."""
    matrix = [[Fraction(value) for value in row] for row in vectors]
    rank = 0
    for column in range(width):
        pivot = next((i for i in range(rank, len(matrix)) if matrix[i][column]), None)
        if pivot is None:
            continue
        matrix[rank], matrix[pivot] = matrix[pivot], matrix[rank]
        pivot_row = matrix[rank]
        for row in matrix[rank + 1 :]:
            factor = row[column] / pivot_row[column]
            for j in range(column, width):
                row[j] -= factor * pivot_row[j]
        rank += 1
    return rank


def verify_oracle(cases, expected):
    for case_id, case in cases.items():
        result = expected[case_id]
        composition = [exact_dot(row, column) for row, column in product(case.rows, case.columns)]
        require(any(composition) == (result.status == "invalid-chain"), f"{case_id}: exact B1 B2 check")
        if result.status == "invalid-chain":
            continue

        width = len(case.flow)
        exact_dim = exact_rank(case.rows, width)
        coexact_dim = exact_rank(case.columns, width)
        if result.status == "ambiguous-rank":
            first, second = case.rows
            gram_product = exact_dot(first, first) * exact_dot(second, second)
            sine_squared = 1 - Fraction(exact_dot(first, second) ** 2, gram_product)
            require(exact_dim == 2 and Fraction("1e-28") < sine_squared < Fraction("1e-20"),
                    f"{case_id}: nonzero direction in the numerical rejection interval")
            continue

        exact, coexact, harmonic = result.components
        require(result.dimensions == (exact_dim, coexact_dim, width - exact_dim - coexact_dim),
                f"{case_id}: exact dimensions")
        require(exact_rank([*case.rows, exact], width) == exact_dim, f"{case_id}: exact component membership")
        require(exact_rank([*case.columns, coexact], width) == coexact_dim,
                f"{case_id}: coexact component membership")
        require(all(exact_dot(a, b) == 0 for a, b in combinations(result.components, 2)),
                f"{case_id}: exact orthogonality")
        require(all(exact_dot(harmonic, direction) == 0 for direction in case.rows + case.columns),
                f"{case_id}: exact harmonic kernel")
        require([sum(values) for values in zip(*result.components)] == case.flow,
                f"{case_id}: exact reconstruction")


def dot(left, right):
    return math.fsum(a * b for a, b in zip(left, right))


def norm(values):
    return math.sqrt(dot(values, values))


def distance(left, right):
    return norm([a - b for a, b in zip(left, right)])


def verify_runtime(cases, expected, actual):
    errors = dict.fromkeys(("oracle", "reconstruction", "orthogonality", "harmonic"), 0.0)
    for case_id, case in cases.items():
        answer, result = expected[case_id], actual[case_id]
        require(result.status == answer.status, f"{case_id}: got {result.status}, expected {answer.status}")
        if result.status != "ok":
            continue
        require(result.dimensions == answer.dimensions, f"{case_id}: got dimensions {result.dimensions}")
        require(all(math.isfinite(value) for part in result.components for value in part),
                f"{case_id}: nonfinite output")
        scale = max(1.0, norm(case.flow))
        for label, actual_part, expected_part in zip(COMPONENTS, result.components, answer.components):
            error = distance(actual_part, expected_part) / scale
            require(error <= TOL, f"{case_id}: {label} relative oracle error {error:.3g}")
            errors["oracle"] = max(errors["oracle"], error)
        reconstruction = [math.fsum(values) for values in zip(*result.components)]
        metrics = {
            "reconstruction": distance(reconstruction, case.flow) / scale,
            "orthogonality": max(abs(dot(a, b)) for a, b in combinations(result.components, 2)) / scale**2,
            "harmonic": max((abs(dot(result.components[2], v)) / (norm(v) * scale)
                             for v in case.rows + case.columns if any(v)), default=0.0),
        }
        for label, error in metrics.items():
            require(error <= TOL, f"{case_id}: scaled {label} error {error:.3g}")
            errors[label] = max(errors[label], error)
    return errors


def verify_agreement(cases, by_language):
    largest = 0.0
    for (left_name, left), (right_name, right) in combinations(by_language.items(), 2):
        for case_id, case in cases.items():
            a, b = left[case_id], right[case_id]
            context = f"{left_name} vs {right_name}, {case_id}"
            require((a.status, a.dimensions) == (b.status, b.dimensions), f"{context}: status or dimensions")
            scale = max(1.0, norm(case.flow))
            for label, aa, bb in zip(COMPONENTS, a.components, b.components):
                error = distance(aa, bb) / scale
                require(error <= TOL, f"{context}: {label} difference {error:.3g}")
                largest = max(largest, error)
    return largest


def verify_anchors():
    proof = (ROOT / "README.md").read_text(encoding="utf-8")
    for anchor in ("hodge-adjoint", "hodge-images-orthogonal", "hodge-harmonic-kernel", "hodge-splitting",
                   "hodge-projections", "hodge-worked", "hodge-failure", "hodge-numerics"):
        require(proof.count(f'<a id="{anchor}"></a>') == 1, f"missing or duplicate proof anchor {anchor}")
    for filename, comment in (("hodge.py", "#"), ("hodge.R", "#"), ("hodge.jl", "#"), ("hodge.js", "//")):
        lines = (ROOT / filename).read_text(encoding="utf-8").splitlines()
        for anchor in ("hodge-orthonormal-basis", "hodge-project", "hodge-decompose"):
            require(lines.count(f"{comment} anchor: {anchor}") == 1, f"{filename}: missing or duplicate {anchor}")


def run(command):
    # R needs a writable temporary directory even for pure computations.
    environment = dict(os.environ, TMPDIR=tempfile.gettempdir())
    process = subprocess.run(command, cwd=ROOT, env=environment, capture_output=True,
                             text=True, encoding="utf-8", timeout=30)
    require(process.returncode == 0, f"{Path(command[0]).name} exited {process.returncode}: {process.stderr.strip()}")
    if process.stderr.strip():
        print(process.stderr.strip(), file=sys.stderr)
    return process.stdout


def main(julia_override):
    start = perf_counter()
    cases = read_cases()
    expected = read_results((ROOT / "expected.tsv").read_text(encoding="utf-8").splitlines(), cases, Fraction)
    verify_oracle(cases, expected)
    verify_anchors()
    print(f"PASS rational oracle, exact boundary composition and anchors ({len(cases)} cases)", flush=True)

    julia = shutil.which(julia_override or "julia")
    if julia and Path(julia).resolve().stem == "julialauncher":
        print("SKIP Julia launcher on PATH can install a runtime. Use --julia with the installed Julia executable.",
              flush=True)
        julia = None
    elif not julia:
        print("SKIP Julia executable not on PATH. Use --julia with a local path.", flush=True)
    require(julia or not julia_override, f"--julia must refer to an installed Julia executable: {julia_override}")
    runtimes = (
        ("Python", sys.executable, (), "hodge.py"),
        ("R", shutil.which("Rscript"), ("--vanilla",), "hodge.R"),
        ("Julia", julia, ("--startup-file=no", "--history-file=no"), "hodge.jl"),
        ("Node.js", shutil.which("node"), (), "hodge.js"),
    )
    by_language = {}
    skipped = []
    for name, executable, flags, filename in runtimes:
        if not executable:
            if name != "Julia":
                print(f"SKIP {name} executable not on PATH", flush=True)
            skipped.append(name)
            continue
        started = perf_counter()
        command = [str(Path(executable).absolute()), *flags]
        version = run([command[0], "--version"]).strip()
        output = run([*command, filename, str(FIXTURE)])
        try:
            actual = read_results(output.splitlines(), cases, float)
            errors = verify_runtime(cases, expected, actual)
        except ValueError as error:
            raise ValueError(f"{name}: {error}") from error
        by_language[name] = actual
        metrics = ", ".join(f"{label}={value:.3g}" for label, value in errors.items())
        print(f"PASS {name} ({version}) {len(cases)} cases in {perf_counter() - started:.3f}s, {metrics}", flush=True)

    largest = verify_agreement(cases, by_language)
    pairs = len(by_language) * (len(by_language) - 1) // 2
    if pairs:
        print(f"PASS cross-language agreement ({pairs} pairs, max scaled difference {largest:.3g})")
    else:
        print("SKIP cross-language agreement requires at least two runtimes")
    print(f"{len(by_language)} runtime(s) passed, {len(skipped)} skipped, {perf_counter() - start:.3f}s total")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--julia", metavar="PATH", help="path to the installed Julia binary outside PATH")
    try:
        main(parser.parse_args().julia)
    except (OSError, ValueError, subprocess.TimeoutExpired) as error:
        sys.exit(f"FAIL {error}")
