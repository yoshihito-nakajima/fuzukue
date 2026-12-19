#!/usr/bin/env node
"use strict";

const { readFileSync } = require("node:fs");

const INTEGER_PATTERN = /^-?[0-9]+$/;
const DECIMAL_PATTERN = /^-?[0-9]+(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?$/;
const DEPENDENCE_TOL = 1e-14;
const RANK_TOL = 1e-10;

function dot(left, right) {
    let result = 0;
    for (let index = 0; index < left.length; index += 1) {
        result += left[index] * right[index];
    }
    return result;
}

// anchor: hodge-orthonormal-basis
function orthonormalBasis(vectors) {
    const basis = [];
    for (const vector of vectors) {
        let magnitude = Math.sqrt(dot(vector, vector));
        if (magnitude === 0) continue;
        let residual = vector.map((value) => value / magnitude);
        for (let pass = 0; pass < 2; pass += 1) {
            for (const unit of basis) {
                const coefficient = dot(unit, residual);
                residual = residual.map((value, index) => value - coefficient * unit[index]);
            }
        }
        magnitude = Math.sqrt(dot(residual, residual));
        if (magnitude <= DEPENDENCE_TOL) continue;
        if (magnitude <= RANK_TOL) return null;
        basis.push(residual.map((value) => value / magnitude));
    }
    return basis;
}

// anchor: hodge-project
function project(flow, basis) {
    let result = Array(flow.length).fill(0);
    for (const unit of basis) {
        const coefficient = dot(unit, flow);
        result = result.map((value, index) => value + coefficient * unit[index]);
    }
    return result;
}

// anchor: hodge-decompose
function decompose(flow, b1Rows, b2Columns) {
    if (b1Rows.some((row) => b2Columns.some((column) => dot(row, column) !== 0))) {
        return ["invalid-chain"];
    }
    const exactBasis = orthonormalBasis(b1Rows);
    const coexactBasis = orthonormalBasis(b2Columns);
    if (exactBasis === null || coexactBasis === null) return ["ambiguous-rank"];
    const exact = project(flow, exactBasis);
    const coexact = project(flow, coexactBasis);
    const harmonic = flow.map((value, index) => value - exact[index] - coexact[index]);
    const ranks = [exactBasis.length, coexactBasis.length,
        flow.length - exactBasis.length - coexactBasis.length];
    return ["ok", ranks, exact, coexact, harmonic];
}

function readVector(field, size, pattern) {
    const tokens = field === "-" ? [] : field.split(",");
    if (tokens.length !== size || tokens.some((token) => !pattern.test(token))) {
        throw new Error(`expected ${size} numbers, got ${field}`);
    }
    const values = tokens.map(Number);
    if (values.some((value) => !(Math.abs(value) <= 1000000))) {
        throw new Error("numbers must be finite and have magnitude at most 1000000");
    }
    return values;
}

function readCase(line) {
    const fields = line.split("\t");
    const dimensions = fields.slice(1, 4);
    if (fields.length !== 7 || dimensions.some((field) => !/^[0-9]+$/.test(field))) {
        throw new Error("expected a case identifier, three nonnegative integer dimensions and three vectors");
    }
    const [n0, n1, n2] = dimensions.map(Number);
    if (Math.max(n0, n1, n2) > 64) throw new Error("dimensions must be at most 64");
    const b1 = readVector(fields[4], n0 * n1, INTEGER_PATTERN);
    const b2 = readVector(fields[5], n1 * n2, INTEGER_PATTERN);
    const flow = readVector(fields[6], n1, DECIMAL_PATTERN);
    const rows = Array.from({ length: n0 }, (_, row) => b1.slice(row * n1, (row + 1) * n1));
    const columns = Array.from({ length: n2 }, (_, column) =>
        Array.from({ length: n1 }, (_, row) => b2[row * n2 + column]));
    return [fields[0], flow, rows, columns];
}

function main(path) {
    for (const line of readFileSync(path, "utf8").split(/\r?\n/)) {
        if (line === "" || line.startsWith("#")) continue;
        const [caseId, ...input] = readCase(line);
        const [status, ...vectors] = decompose(...input);
        console.log([caseId, status, ...vectors.map((vector) => vector.join(",") || "-")].join("\t"));
    }
}

if (process.argv.length !== 3) throw new Error("usage: node hodge.js cases.tsv");
main(process.argv[2]);
