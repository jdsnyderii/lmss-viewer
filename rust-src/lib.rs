#![no_std]
#![allow(static_mut_refs)]

extern crate alloc;

use alloc::vec::Vec;
use alloc::vec;
use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::panic::PanicInfo;

// ---------------------------------------------------------------------
// Minimal bump allocator. No dealloc (fine for a query-driven, page-
// lifetime tool); backed by a static linear-memory arena.
// ---------------------------------------------------------------------

const ARENA_SIZE: usize = 48 * 1024 * 1024; // 48MB

#[repr(align(16))]
struct Arena(UnsafeCell<[u8; ARENA_SIZE]>);
unsafe impl Sync for Arena {}

static ARENA: Arena = Arena(UnsafeCell::new([0u8; ARENA_SIZE]));
static mut BUMP_OFFSET: usize = 0;

struct BumpAllocator;

unsafe impl GlobalAlloc for BumpAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let base = ARENA.0.get() as *mut u8;
        let align = layout.align();
        let start = (BUMP_OFFSET + align - 1) & !(align - 1);
        let end = start + layout.size();
        if end > ARENA_SIZE {
            return core::ptr::null_mut();
        }
        BUMP_OFFSET = end;
        base.add(start)
    }
    unsafe fn dealloc(&self, _ptr: *mut u8, _layout: Layout) {
        // no-op: bump allocator never frees individual allocations
    }
}

#[global_allocator]
static ALLOCATOR: BumpAllocator = BumpAllocator;

#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    core::arch::wasm32::unreachable()
}

// ---------------------------------------------------------------------
// Embedded ontology data, parsed once on first use.
// Binary layout (little-endian):
//   u32 node_count
//   per node: u32 parent_id (0xFFFFFFFF = none), u16 name_len, name bytes (utf8)
//   u32 extra_link_count
//   per link: u32 parent_id, u32 child_id
// ---------------------------------------------------------------------

static RAW: &[u8] = include_bytes!("lmss_graph.bin");

struct Node {
    name: &'static str,
    parent: u32, // 0xFFFFFFFF for root
    children: Vec<u32>,
    extra_parents: Vec<u32>,
}

struct Graph {
    nodes: Vec<Node>,
}

static mut GRAPH: Option<Graph> = None;

fn read_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}
fn read_u16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

fn build_graph() -> Graph {
    let mut off = 0usize;
    let node_count = read_u32(RAW, off) as usize;
    off += 4;

    let mut nodes: Vec<Node> = Vec::with_capacity(node_count);
    let mut parent_of: Vec<u32> = Vec::with_capacity(node_count);

    for _ in 0..node_count {
        let parent = read_u32(RAW, off);
        off += 4;
        let name_len = read_u16(RAW, off) as usize;
        off += 2;
        let name_bytes = &RAW[off..off + name_len];
        off += name_len;
        let name = core::str::from_utf8(name_bytes).unwrap_or("?");
        parent_of.push(parent);
        nodes.push(Node {
            name,
            parent,
            children: Vec::new(),
            extra_parents: Vec::new(),
        });
    }

    let extra_count = read_u32(RAW, off) as usize;
    off += 4;
    let mut extra_links: Vec<(u32, u32)> = Vec::with_capacity(extra_count);
    for _ in 0..extra_count {
        let p = read_u32(RAW, off);
        off += 4;
        let c = read_u32(RAW, off);
        off += 4;
        extra_links.push((p, c));
    }

    for (idx, &p) in parent_of.iter().enumerate() {
        if p != 0xFFFFFFFF {
            nodes[p as usize].children.push(idx as u32);
        }
    }
    for (p, c) in extra_links {
        nodes[c as usize].extra_parents.push(p);
        nodes[p as usize].children.push(c);
    }

    Graph { nodes }
}

fn graph() -> &'static Graph {
    unsafe {
        if GRAPH.is_none() {
            GRAPH = Some(build_graph());
        }
        GRAPH.as_ref().unwrap()
    }
}

// ---------------------------------------------------------------------
// Tiny manual JSON writer (no serde — keeps this no_std + dependency-free)
// ---------------------------------------------------------------------

fn json_escape(out: &mut Vec<u8>, s: &str) {
    out.push(b'"');
    for ch in s.bytes() {
        match ch {
            b'"' => out.extend_from_slice(b"\\\""),
            b'\\' => out.extend_from_slice(b"\\\\"),
            0x00..=0x1f => {
                out.extend_from_slice(b"\\u00");
                let hex = b"0123456789abcdef";
                out.push(hex[(ch >> 4) as usize]);
                out.push(hex[(ch & 0xf) as usize]);
            }
            _ => out.push(ch),
        }
    }
    out.push(b'"');
}

fn push_u32(out: &mut Vec<u8>, mut v: u32) {
    if v == 0 {
        out.push(b'0');
        return;
    }
    let mut tmp = [0u8; 10];
    let mut i = 10;
    while v > 0 {
        i -= 1;
        tmp[i] = b'0' + (v % 10) as u8;
        v /= 10;
    }
    out.extend_from_slice(&tmp[i..]);
}

fn node_summary(out: &mut Vec<u8>, g: &Graph, id: u32) {
    let n = &g.nodes[id as usize];
    out.push(b'{');
    out.extend_from_slice(b"\"id\":");
    push_u32(out, id);
    out.extend_from_slice(b",\"name\":");
    json_escape(out, n.name);
    out.extend_from_slice(b",\"childCount\":");
    push_u32(out, n.children.len() as u32);
    out.extend_from_slice(b",\"extraParentCount\":");
    push_u32(out, n.extra_parents.len() as u32);
    out.push(b'}');
}

// ---------------------------------------------------------------------
// Output buffer handed back to JS (leaked each call; fine for a
// session-scoped interactive tool).
// ---------------------------------------------------------------------

fn emit(bytes: Vec<u8>) -> u64 {
    let boxed = bytes.into_boxed_slice();
    let len = boxed.len() as u64;
    let ptr = alloc::boxed::Box::leak(boxed).as_ptr() as u64;
    (ptr << 32) | len
}

// ---------------------------------------------------------------------
// Exported FFI surface
// ---------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn alloc_buf(len: u32) -> *mut u8 {
    let v: Vec<u8> = vec![0u8; len as usize];
    alloc::boxed::Box::leak(v.into_boxed_slice()).as_mut_ptr()
}

#[no_mangle]
pub extern "C" fn node_count() -> u32 {
    graph().nodes.len() as u32
}

/// Root node id (the synthetic "SALI LMSS 2.0" node).
#[no_mangle]
pub extern "C" fn root_id() -> u32 {
    0
}

/// Returns JSON: {"id","name","parent","childCount","extraParentCount","children":[ids...],"extraParents":[ids...]}
#[no_mangle]
pub extern "C" fn get_node(id: u32) -> u64 {
    let g = graph();
    let mut out = Vec::with_capacity(256);
    if (id as usize) >= g.nodes.len() {
        out.extend_from_slice(b"null");
        return emit(out);
    }
    let n = &g.nodes[id as usize];
    out.push(b'{');
    out.extend_from_slice(b"\"id\":");
    push_u32(&mut out, id);
    out.extend_from_slice(b",\"name\":");
    json_escape(&mut out, n.name);
    out.extend_from_slice(b",\"parent\":");
    if n.parent == 0xFFFFFFFF {
        out.extend_from_slice(b"null");
    } else {
        push_u32(&mut out, n.parent);
    }
    out.extend_from_slice(b",\"children\":[");
    for (i, &c) in n.children.iter().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        node_summary(&mut out, g, c);
    }
    out.extend_from_slice(b"],\"extraParents\":[");
    for (i, &p) in n.extra_parents.iter().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        node_summary(&mut out, g, p);
    }
    out.extend_from_slice(b"]}");
    emit(out)
}

/// Case-insensitive substring search over node names.
/// `ptr`/`len` point at a UTF-8 query string previously written via alloc_buf.
/// Returns JSON array of up to `limit` matches: [{"id","name","path":["..","..",name]}]
#[no_mangle]
pub extern "C" fn search(ptr: *const u8, len: u32, limit: u32) -> u64 {
    let g = graph();
    let query_bytes = unsafe { core::slice::from_raw_parts(ptr, len as usize) };
    let query = core::str::from_utf8(query_bytes).unwrap_or("");
    let query_lower = to_lower_ascii(query);

    let mut out = Vec::with_capacity(1024);
    out.push(b'[');
    let mut found = 0u32;
    let mut first = true;

    if !query_lower.is_empty() {
        for (id, n) in g.nodes.iter().enumerate() {
            if found >= limit {
                break;
            }
            let name_lower = to_lower_ascii(n.name);
            if contains(&name_lower, &query_lower) {
                if !first {
                    out.push(b',');
                }
                first = false;
                out.push(b'{');
                out.extend_from_slice(b"\"id\":");
                push_u32(&mut out, id as u32);
                out.extend_from_slice(b",\"name\":");
                json_escape(&mut out, n.name);
                out.extend_from_slice(b",\"path\":[");
                write_path(&mut out, g, id as u32);
                out.extend_from_slice(b"]}");
                found += 1;
            }
        }
    }
    out.push(b']');
    emit(out)
}

fn write_path(out: &mut Vec<u8>, g: &Graph, id: u32) {
    // collect ancestor chain (primary parents only) then write root -> leaf
    let mut chain: Vec<u32> = Vec::new();
    let mut cur = id;
    loop {
        chain.push(cur);
        let p = g.nodes[cur as usize].parent;
        if p == 0xFFFFFFFF {
            break;
        }
        cur = p;
    }
    for (i, nid) in chain.iter().rev().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        json_escape(out, g.nodes[*nid as usize].name);
    }
}

fn to_lower_ascii(s: &str) -> Vec<u8> {
    s.bytes().map(|b| b.to_ascii_lowercase()).collect()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return needle.is_empty();
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}
