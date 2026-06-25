# SALI LMSS 2.0 — WASM-powered ontology explorer

## Run it locally

Browsers block `fetch()` of local files over `file://`, so you need a tiny
local server — no install required, Python's built-in one works fine:

```bash
cd lmss-viewer
python3 -m http.server 8000
```

Then open **http://localhost:8000** in your browser.

(Node alternative: `npx serve .`)

Folder contents:
- `index.html` — the D3 viewer (UI, rendering, pan/zoom/search wiring)
- `lmss.wasm` — the compiled Rust module (graph data + query logic)
- `rust-src/` — the Rust source, for inspection or rebuilding

## What's running where

- **WASM (Rust, `no_std`)**: holds the full 18,325-node LMSS ontology graph
  (embedded at compile time as a 567KB binary blob), and exposes three
  functions to JS — `get_node(id)` (a node + its children + its DAG
  cross-parents), `search(query)` (linear substring scan over all names),
  and `node_count()`. No JSON is pre-shipped to the browser; the tree is
  built lazily, one `get_node()` call per expand.
- **JS/D3**: everything visual — the collapsible tree layout, pan/zoom,
  the search results panel, tooltips. It calls into WASM and renders
  whatever comes back.

Dashed orange lines in the tree are real secondary `rdfs:subClassOf`
parents pulled from the OWL file (e.g. *Cryptocurrency Law* sits under
both *Banking Law* and *Securities and Financial Instruments Law*) — not
a cosmetic flourish, this is the actual DAG structure.

## Rebuilding the WASM module yourself

This needs a Rust toolchain with the `wasm32-unknown-unknown` target. The
easy way (regular `rustup` install, not what I had to do in the sandbox):

```bash
rustup target add wasm32-unknown-unknown
cd rust-src
cargo build --release --target wasm32-unknown-unknown
cp target/wasm32-unknown-unknown/release/lmss_wasm.wasm ../lmss.wasm
```

That's it — `rustup`-managed toolchains ship a prebuilt `core`/`alloc` for
wasm32 plus a matched `rust-lld`, so the normal `cargo build` just works.
(The sandbox I built this in only had Debian's `apt` Rust package, which
doesn't include the wasm32 standard library or a compatible bundled
linker — I had to bootstrap `core`/`alloc` from source via the unstable
`-Z build-std` flag and hand-patch the linked `.rlib` files to work
around a `lld` version mismatch. None of that is needed on a normal
machine with `rustup`.)

To point the module at a different/updated ontology, regenerate
`rust-src/lmss_graph.bin` from `LMSS.owl` (the Python extraction script
that built it walks the OWL graph with `rdflib`, picks a BFS spanning
tree from `Thing` as the primary parent for each class, and records any
additional `subClassOf` parents as cross-links) and rebuild.
