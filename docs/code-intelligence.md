# Local code search

Coda provides local code navigation through `code_search`, `code_symbol`,
`code_outline` and `code_read_range`. The index extracts definitions from Rust,
TypeScript and TSX files with Tree-sitter. It honors ignore files and skips
binary files and files larger than 1 MiB.

`code_search` matches indexed symbol names by literal prefix. It does not search
all source text. Use `grep` for arbitrary text, comments, string literals or
files in languages the index does not support. `code_symbol` finds indexed
definitions by exact name. `code_outline` lists indexed definitions in one
file, and `code_read_range` reads the indicated lines from disk.

The first line from an index-backed tool reports whether the index is fresh,
stale or empty. A stale result may omit new definitions or point to old line
numbers. When a result is stale, check it with `grep` and `code_read_range`
before relying on it. When the index is empty or the tool reports that the
index is unavailable, use `grep` to find candidate files, then `read` or
`code_read_range` to inspect them. For unsupported languages, use `grep` and
`read` directly.

These fallbacks search local workspace files and do not require a model to
interpret search results. `grep` searches file contents with a regular
expression; `list` can locate files by path pattern.
