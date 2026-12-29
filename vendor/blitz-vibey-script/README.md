# Vendored fork of blitz-vibey-script

Copied from DioxusLabs/blitz @ 5a130bcb (packages/blitz-vibey-script,
MIT OR Apache-2.0, licenses alongside) because upstream is
publish=false and per-page Boa runtime creation dominates JS
extraction cost. Local changes are marked `// blitz-reader fork:`.
Drop this directory and depend on the published crate once upstream
ships it (and, ideally, lazy binding installation).
