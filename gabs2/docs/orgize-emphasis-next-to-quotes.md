# orgize: emphasis markers next to double quotes are not recognized

Status: worked around in the site, patch to be sent upstream to
[orgize-ng](https://github.com/szaffarano/orgize) (maintained fork of
[orgize](https://github.com/PoiScript/orgize), which has the same bug).

## The problem

Org accepts emphasis markup right after an opening double quote and right
before a closing one, so both of these are valid Org:

```org
"I don't like ~curl | sh~"
("/Instruction Set Architecture/")
```

Emacs exports them as `"I don't like <code>curl | sh</code>"` and
`("<i>Instruction Set Architecture</i>")`. orgize doesn't recognize the
markup and leaves the markers in the text: `"I don't like ~curl | sh~"`.

## What Org does

The characters allowed around emphasis are defined by
`org-emphasis-regexp-components` (in `org.el`). Its default value is:

| Part | Default | Meaning |
|---|---|---|
| pre | `-[:space:]('"{` | characters allowed right before the opening marker |
| post | `-[:space:].,:!?;'")}\[` | characters allowed right after the closing marker |

So `"` is valid both before and after an emphasized text, and `'` is also
valid before it.

## What orgize does

In orgize-ng 0.11.0, `src/syntax/emphasis.rs`:

```rust
fn validate_marker(pos: usize, text: Input) -> bool {
    if text.as_bytes()[pos - 1].is_ascii_whitespace() {
        false
    } else if let Some(post) = text.as_bytes().get(pos + 1) {
        b" \t\r\n-.,;:!?')}[".contains(post)
    } else {
        true
    }
}

pub fn verify_pre(input: &str) -> bool {
    if input.is_empty() {
        return true;
    }
    matches!(
        input.as_bytes()[input.len() - 1],
        b'\t' | b' ' | b'-' | b'(' | b'{' | b'\\' | b'"' | b'\r' | b'\n'
    )
}
```

Compared to Org's defaults:

- `validate_marker` (post) is missing `"`. This is the bug that breaks the
  examples above: the closing marker is followed by `"`, so it's rejected.
- `verify_pre` (pre) is missing `'`, so `'/word/'` doesn't work either.
- `verify_pre` accepts `\`, which isn't in Org's defaults. Probably
  intentional (or harmless), but worth checking when sending the patch.

The original orgize (0.10.0-alpha.10) has the same lists. orgize 0.9.0 has
a similar problem in `src/elements/emphasis.rs` (`validate_marker` without
`"`).

A zero-width space between the marker and the quote doesn't work around it,
since it isn't in either list.

## Proposed fix

```diff
--- a/src/syntax/emphasis.rs
+++ b/src/syntax/emphasis.rs
@@ fn validate_marker(pos: usize, text: Input) -> bool {
-        b" \t\r\n-.,;:!?')}[".contains(post)
+        b" \t\r\n-.,;:!?'\")}[".contains(post)
@@ pub fn verify_pre(input: &str) -> bool {
-        b'\t' | b' ' | b'-' | b'(' | b'{' | b'\\' | b'"' | b'\r' | b'\n'
+        b'\t' | b' ' | b'-' | b'(' | b'{' | b'\\' | b'"' | b'\'' | b'\r' | b'\n'
```

Tests to add alongside the existing ones in `emphasis.rs`:

```rust
// Closing marker followed by a double quote.
assert!(code_node(("~curl | sh~\"", config).into()).is_ok());
assert!(italic_node(("/word/\")", config).into()).is_ok());
```

And a parse-level test, so the pre side is covered too:

```rust
let org = Org::parse("He said \"~curl | sh~\" and '/left/'.");
assert_eq!(org.first_node::<Code>().unwrap().text(), "curl | sh");
assert!(org.first_node::<Italic>().is_some());
```

(Adjust to the test helpers the crate uses; the exact accessor names may
differ.)

## Workaround in the site

Until the fix is released, the two affected spots use an inline HTML export
snippet instead of Org markup:

- `posts/fuck-off-with-your-curl-sh.org`: `"I don't like @@html:<code>curl | sh</code>@@"`
- `posts/zen-traducao.org`: `("@@html:<i>Instruction Set Architecture</i>@@")`

Once orgize-ng has the fix, these can go back to `~curl | sh~` and
`/Instruction Set Architecture/`.
