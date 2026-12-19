#!/usr/bin/env julia

const INTEGER_PATTERN = r"^-?[0-9]+$"
const DECIMAL_PATTERN = r"^-?[0-9]+(\.[0-9]+)?([eE][+-]?[0-9]+)?$"
const DEPENDENCE_TOL = 1e-14
const RANK_TOL = 1e-10

dot(left, right) = sum((a * b for (a, b) in zip(left, right)); init = 0.0)

# anchor: hodge-orthonormal-basis
function orthonormal_basis(vectors)
    basis = Vector{Float64}[]
    for vector in vectors
        magnitude = sqrt(dot(vector, vector))
        magnitude == 0 && continue
        residual = vector / magnitude
        for _ in 1:2, unit in basis
            residual -= dot(unit, residual) * unit
        end
        magnitude = sqrt(dot(residual, residual))
        magnitude <= DEPENDENCE_TOL && continue
        magnitude <= RANK_TOL && return nothing
        push!(basis, residual / magnitude)
    end
    return basis
end

# anchor: hodge-project
function project(flow, basis)
    result = zeros(length(flow))
    for unit in basis
        result += dot(unit, flow) * unit
    end
    return result
end

# anchor: hodge-decompose
function decompose(flow, b1_rows, b2_columns)
    for row in b1_rows, column in b2_columns
        dot(row, column) != 0 && return ("invalid-chain",)
    end
    exact_basis = orthonormal_basis(b1_rows)
    coexact_basis = orthonormal_basis(b2_columns)
    if isnothing(exact_basis) || isnothing(coexact_basis)
        return ("ambiguous-rank",)
    end
    exact = project(flow, exact_basis)
    coexact = project(flow, coexact_basis)
    ranks = (length(exact_basis), length(coexact_basis),
             length(flow) - length(exact_basis) - length(coexact_basis))
    return "ok", ranks, exact, coexact, flow - exact - coexact
end

function read_vector(field, size, pattern)
    tokens = field == "-" ? String[] : split(field, ','; keepempty = true)
    if length(tokens) != size || any(token -> !occursin(pattern, token), tokens)
        error("expected $size numbers, got $field")
    end
    values = [parse(Float64, token) for token in tokens]
    if any(value -> !(abs(value) <= 1_000_000), values)
        error("numbers must be finite and have magnitude at most 1000000")
    end
    return values
end

function read_case(line)
    fields = split(line, '\t'; keepempty = true)
    if length(fields) != 7 || any(field -> !occursin(r"^[0-9]+$", field), fields[2:4])
        error("expected a case identifier, three nonnegative integer dimensions and three vectors")
    end
    dimensions = parse.(Float64, fields[2:4])
    maximum(dimensions) <= 64 || error("dimensions must be at most 64")
    n0, n1, n2 = Int.(dimensions)
    b1 = read_vector(fields[5], n0 * n1, INTEGER_PATTERN)
    b2 = read_vector(fields[6], n1 * n2, INTEGER_PATTERN)
    flow = read_vector(fields[7], n1, DECIMAL_PATTERN)
    rows = [b1[(row - 1) * n1 + 1 : row * n1] for row in 1:n0]
    columns = [[b2[(row - 1) * n2 + column] for row in 1:n1] for column in 1:n2]
    return fields[1], flow, rows, columns
end

encode(vector) = isempty(vector) ? "-" : join(vector, ',')

function main(path)
    for line in eachline(path)
        (isempty(line) || startswith(line, '#')) && continue
        case_id, flow, rows, columns = read_case(line)
        status, vectors... = decompose(flow, rows, columns)
        println(join((case_id, status, map(encode, vectors)...), '\t'))
    end
end

length(ARGS) == 1 || error("usage: julia --startup-file=no hodge.jl cases.tsv")
main(ARGS[1])
