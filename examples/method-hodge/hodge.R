#!/usr/bin/env Rscript

integer_pattern <- "^-?[0-9]+$"
decimal_pattern <- "^-?[0-9]+(\\.[0-9]+)?([eE][+-]?[0-9]+)?$"
dependence_tol <- 1e-14
rank_tol <- 1e-10

dot <- function(left, right) sum(left * right)

# anchor: hodge-orthonormal-basis
orthonormal_basis <- function(vectors) {
  basis <- list()
  for (vector in vectors) {
    magnitude <- sqrt(dot(vector, vector))
    if (magnitude == 0) next
    residual <- vector / magnitude
    for (pass in seq_len(2L)) {
      for (unit in basis) residual <- residual - dot(unit, residual) * unit
    }
    magnitude <- sqrt(dot(residual, residual))
    if (magnitude <= dependence_tol) next
    if (magnitude <= rank_tol) return(NULL)
    basis[[length(basis) + 1L]] <- residual / magnitude
  }
  basis
}

# anchor: hodge-project
project <- function(flow, basis) {
  result <- numeric(length(flow))
  for (unit in basis) result <- result + dot(unit, flow) * unit
  result
}

# anchor: hodge-decompose
decompose <- function(flow, b1_rows, b2_columns) {
  for (row in b1_rows) {
    for (column in b2_columns) {
      if (dot(row, column) != 0) return(list("invalid-chain"))
    }
  }
  exact_basis <- orthonormal_basis(b1_rows)
  coexact_basis <- orthonormal_basis(b2_columns)
  if (is.null(exact_basis) || is.null(coexact_basis)) return(list("ambiguous-rank"))
  exact <- project(flow, exact_basis)
  coexact <- project(flow, coexact_basis)
  ranks <- c(length(exact_basis), length(coexact_basis),
             length(flow) - length(exact_basis) - length(coexact_basis))
  list("ok", ranks, exact, coexact, flow - exact - coexact)
}

read_vector <- function(field, size, pattern) {
  tokens <- if (field == "-") character() else strsplit(field, ",", fixed = TRUE)[[1L]]
  if (length(tokens) != size || field == "" || endsWith(field, ",") ||
      any(!grepl(pattern, tokens))) {
    stop("expected ", size, " numbers, got ", field)
  }
  values <- as.numeric(tokens)
  if (any(!is.finite(values) | abs(values) > 1000000)) {
    stop("numbers must be finite and have magnitude at most 1000000")
  }
  values
}

read_case <- function(line) {
  fields <- strsplit(paste0(line, "\t!"), "\t", fixed = TRUE)[[1L]]
  if (length(fields) != 8L || any(!grepl("^[0-9]+$", fields[2:4]))) {
    stop("expected a case identifier, three nonnegative integer dimensions and three vectors")
  }
  dimensions <- as.numeric(fields[2:4])
  if (any(dimensions > 64)) stop("dimensions must be at most 64")
  n0 <- dimensions[[1L]]
  n1 <- dimensions[[2L]]
  n2 <- dimensions[[3L]]
  b1 <- read_vector(fields[[5L]], n0 * n1, integer_pattern)
  b2 <- read_vector(fields[[6L]], n1 * n2, integer_pattern)
  flow <- read_vector(fields[[7L]], n1, decimal_pattern)
  rows <- lapply(seq_len(n0), function(row) b1[(row - 1L) * n1 + seq_len(n1)])
  columns <- lapply(seq_len(n2), function(column) b2[(seq_len(n1) - 1L) * n2 + column])
  list(fields[[1L]], flow, rows, columns)
}

encode <- function(vector) {
  if (!length(vector)) return("-")
  paste(sprintf("%.17g", vector), collapse = ",")
}

args <- commandArgs(trailingOnly = TRUE)
if (length(args) != 1L) stop("usage: Rscript --vanilla hodge.R cases.tsv")
for (line in readLines(args[[1L]], warn = FALSE, encoding = "UTF-8")) {
  if (line == "" || startsWith(line, "#")) next
  input <- read_case(line)
  result <- decompose(input[[2L]], input[[3L]], input[[4L]])
  fields <- c(input[[1L]], result[[1L]], vapply(result[-1L], encode, character(1L)))
  cat(paste(fields, collapse = "\t"), "\n", sep = "")
}
