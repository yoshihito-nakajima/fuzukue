#!/usr/bin/env python3
"""Project edge flows in a small Euclidean chain complex."""

import math
import re
import sys


INTEGER = re.compile(r"-?[0-9]+")
DECIMAL = re.compile(r"-?[0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?")
DEPENDENCE_TOL = 1e-14
RANK_TOL = 1e-10


def dot(left, right):
    return sum(a * b for a, b in zip(left, right))


# anchor: hodge-orthonormal-basis
def orthonormal_basis(vectors):
    basis = []
    for vector in vectors:
        length = math.sqrt(dot(vector, vector))
        if length == 0:
            continue
        residual = [value / length for value in vector]
        for _ in range(2):
            for unit in basis:
                coefficient = dot(unit, residual)
                residual = [value - coefficient * q for value, q in zip(residual, unit)]
        length = math.sqrt(dot(residual, residual))
        if length <= DEPENDENCE_TOL:
            continue
        if length <= RANK_TOL:
            return None
        basis.append([value / length for value in residual])
    return basis


# anchor: hodge-project
def project(flow, basis):
    result = [0.0] * len(flow)
    for unit in basis:
        coefficient = dot(unit, flow)
        result = [value + coefficient * q for value, q in zip(result, unit)]
    return result


# anchor: hodge-decompose
def decompose(flow, b1_rows, b2_columns):
    if any(dot(row, column) != 0 for row in b1_rows for column in b2_columns):
        return ("invalid-chain",)
    exact_basis = orthonormal_basis(b1_rows)
    coexact_basis = orthonormal_basis(b2_columns)
    if exact_basis is None or coexact_basis is None:
        return ("ambiguous-rank",)
    exact = project(flow, exact_basis)
    coexact = project(flow, coexact_basis)
    harmonic = [x - e - c for x, e, c in zip(flow, exact, coexact)]
    ranks = len(exact_basis), len(coexact_basis), len(flow) - len(exact_basis) - len(coexact_basis)
    return "ok", ranks, exact, coexact, harmonic


def read_vector(field, size, pattern, convert):
    tokens = [] if field == "-" else field.split(",")
    if len(tokens) != size or any(not pattern.fullmatch(token) for token in tokens):
        raise ValueError(f"expected {size} numbers, got {field!r}")
    values = [convert(token) for token in tokens]
    if any(not abs(value) <= 1_000_000 for value in values):
        raise ValueError("numbers must be finite and have magnitude at most 1000000")
    return values


def read_case(line):
    case_id, *dimensions, b1_field, b2_field, flow_field = line.split("\t")
    if len(dimensions) != 3 or any(not re.fullmatch(r"[0-9]+", field) for field in dimensions):
        raise ValueError("expected three nonnegative integer dimensions")
    n0, n1, n2 = map(int, dimensions)
    if max(n0, n1, n2) > 64:
        raise ValueError("dimensions must be at most 64")
    b1 = read_vector(b1_field, n0 * n1, INTEGER, int)
    b2 = read_vector(b2_field, n1 * n2, INTEGER, int)
    flow = read_vector(flow_field, n1, DECIMAL, float)
    rows = [b1[row * n1 : (row + 1) * n1] for row in range(n0)]
    columns = [b2[column::n2] for column in range(n2)]
    return case_id, flow, rows, columns


def main(path):
    with open(path, encoding="utf-8") as fixture:
        for line in fixture:
            line = line.rstrip("\n")
            if not line or line.startswith("#"):
                continue
            case_id, *inputs = read_case(line)
            status, *vectors = decompose(*inputs)
            fields = [",".join(format(value, ".17g") for value in vector) or "-" for vector in vectors]
            print(case_id, status, *fields, sep="\t")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit("usage: python3 hodge.py cases.tsv")
    main(sys.argv[1])
