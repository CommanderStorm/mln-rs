# mln-rs-regex

Regular expression style expression plugins for
[mln-rs](https://crates.io/crates/mln-rs), written solely against `mln_plugin`:

- `org.maplibre.regex-match`:
  `["org.maplibre.regex-match", text, pattern] -> boolean` tests whether a
  regular expression matches anywhere in `text`.
- `org.maplibre.regex-replace`:
  `["org.maplibre.regex-replace", text, pattern, replacement] -> string`
  replaces all regex matches in `text` (supports `$1` capture groups).

Both plugins can share a bounded [`RegexCache`] so compiled regular expressions
are reused across evaluations:

```rust,ignore
let cache = mln_regex::RegexCache::new();
builder.add_expression_plugin(mln_regex::RegexMatchPlugin::with_cache(cache.clone()))?;
builder.add_expression_plugin(mln_regex::RegexReplacePlugin::with_cache(cache))?;
```

Part of [mln-rs](https://github.com/maplibre/mln-rs), a MapLibre map renderer
written in Rust.
