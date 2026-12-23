# 9front-rust

Rust for 9front (Plan 9): the targets `x86_64-unknown-plan9`, `i686-unknown-plan9` and
`aarch64-unknown-plan9` (arm64) and `riscv64gc-unknown-plan9` (riscv64), cross and native, with std on 9front's own
C library (as `libp9.a`, its names `__p9_*`), cross-compiled on Linux. C and C++ in crates
are APE programs as any; APE is linked beside the native libc. Programs are linked by
9space's gcc (`GCC_DIR` of 9space's `dist/paths.env`, `toolchain/gcc`) as cross gcc (its `build/`)
against 9space's 9front tree (`TREE`, `tree`, branch `main`; its tests take another
with `PLAN9=`, e.g. a worktree of the branch `gcc`).

Log of the port: `NOTES.md`.

## Layout

- `rust/`, `libc/`: the sources from archives, not clones (`./fetch.sh`: `sources.txt`,
  `sha256.txt`, Rust's release key in `keys/`): Rust's nightly source archive (with its
  cargo, backtrace and llvm-project in it) and libc's crate, each made a repository of its
  own with the archive tagged (`nightly-<date>`, the version); the port is on their branch
  `plan9`.
- `patches/rust`, `patches/cargo`, `patches/backtrace`, `patches/llvm-project`,
  `patches/libc`: the branches `plan9` as patch series (`git format-patch`); cargo,
  backtrace and llvm-project are directories of `rust/` and their series apply there.
  After a commit `scripts/rust-patches.sh diff` writes them; `scripts/rust-patches.sh
  apply` makes the branches from the tags (`fetch.sh` runs it). `BASE`: the upstream
  commit (rust: the nightly's) or version, for reference.
- `tests/`: test programs; `tests/guest.sh` runs programs in the 9front guest.
- `bootstrap.toml.example`: `rust/bootstrap.toml` (`$GCC9`: toolchain/gcc, GCC_DIR; `$RUST9`: this one, RUST_DIR).

## Porting crates

Native Plan 9 calls go through the `libc` crate (its functions are bound to `__p9_*`) or
`#[link_name = "__p9_open"]` & co.: a plain `extern "C" { fn open(...) }` is APE's open.
`scripts/crates-patch.sh diff` warns about such declarations in the crate patches.

Cranelift's JIT (cranelift-jit, region, target-lexicon; NOTES.md, "Cranelift's JIT on
plan9"): code memory is segments whose pages are made executable by 9space's segprot(2)
after they were written (W^X: never writable and executable at once), the libcalls come
from a table (no dlsym). It needs a 9space kernel with segprot (2026-12-10).

## Window system crates

For Rust programs in windows of wsys or rio (9space's ui plan): winit,
raw-window-handle, softbuffer and wgpu with backends for 9front, on top of our
own `plan9/p9win` (MIT, only std: the process's window through draw(3), readers
of `/dev/mouse`, `/dev/kbd` and `/dev/wctl`, `/dev/cursor`, label, wctl,
snarf; a window that outlives its wsys: made again in the next one, `wsys.rs`).
Their changes are patches like the other crates' (`patches/crates`,
"9front" in them; `cargo --config cargo-plan9.toml`):

- `raw-window-handle-0.6.2`: `RawWindowHandle::Plan9`, `RawDisplayHandle::Plan9`.
- `winit-0.30.13`: `src/platform_impl/plan9` (after orbital): one window a
  process; the readers' input in a queue the loop waits on; a key press waits
  up to 30 ms for kbd(3)'s character (its `text`); size, place, hiding and
  fullscreen through `/dev/wctl`; cursors; `run_on_demand`, `pump_events`;
  `set_visible(false)` neither minimized nor occluded (eframe until its first
  frame).
- `softbuffer-0.4.8`: `src/backends/plan9.rs` (the buffer into the window,
  the damage only); used without its default features.
- `wgpu-30.0.1`, `wgpu-core-30.0.1`, `wgpu-hal-30.0.1`: the Vulkan backend on
  plan9 (ash without dlopen, the static libvulkan.a's `vkGetInstanceProcAddr`,
  `VK_PLAN9_surface`); programs link `-l draw -l 9 -l fmt -l utf -l stdc++`.
- `wgpu-28.0.0`, `wgpu-core-28.0.1`, `wgpu-hal-28.0.1`: the same for wgpu 28
  (Masonry's git revision, 9front's ui); wgpu-hal names what libvulkan.a needs
  after it (`draw 9 fmt utf stdc++`): no `-l` flags in the program.
- `imaging_vello-0.0.1`: `VelloRenderer::with_pipeline_cache` (vello's
  `RendererOptions.pipeline_cache`): 9front's ui keeps the compiled
  pipelines across starts (`$home/lib/ui/cache`).
- `eframe-0.37.0`: egui's framework with or without a GPU: the feature
  `software` (`src/native/painter.rs`) paints on the processor
  (hdrshot-egui-backend, egui_software_backend for egui 0.37) into softbuffer.
  With `wgpu` too, wgpu's painter is tried first and the processor takes over
  when wgpu finds no adapter (`EFRAME_RENDERER=software|wgpu`,
  `Renderer::Software` choose); without `wgpu` no Vulkan is linked (`-l draw
  -l 9 -l fmt -l utf`: for arm64, which has no libvulkan.a). `tests/crates/eframetest`
  (`-r wgpu|software`: the painter it must get; `--no-default-features`: without wgpu).

9front's tree keeps a copy with full sources in `sys/src/rust` (it builds
offline and on 9front itself, where this repository is not): after a change
here (`scripts/crates-patch.sh diff`), 9front's `sys/src/build/rust/crates.sh`
copies them over; its tests/static compares. 9front's `tests/winit`
(winittest, eguitest: egui on the processor; eframetest: eframe falling back to
the processor without a GPU, also without wgpu) uses that copy; its `sys/src/build/rust/vendor.sh` vendors the rest. Not yet: glutin (egui's GL), several windows a process, IME.

## Build

    ./fetch.sh                                 # the nightly and libc's crate (signature, sha256), the patches on plan9,
                                               # rust/bootstrap.toml, crates/ (the patched crates), cargo-plan9.toml
    cd rust && ./x build --stage 1 library --target x86_64-unknown-linux-gnu,x86_64-unknown-plan9
    scripts/build-cargo.sh                     # cargo for 9front
    tests/run.sh; tests/cargo.sh               # in the 9front guest

## Use

    TOP=$PWD; . scripts/9space-paths.sh          # GCC_DIR and the others from dist/paths.env
    PATH=$GCC_DIR/build/amd64/cross/bin:$PATH
    rust/build/host/stage1/bin/rustc --edition 2024 --target x86_64-unknown-plan9 -O hello.rs

## Install on 9front

`scripts/install.sh` (`objtype=386`, `objtype=arm64`, `objtype=riscv64`) makes the toolchain for an installed 9front
system, an optional install, as archives with paths from `/`:

- `out/$objtype/rust-T.tgz`: rustc, cargo, std (T: `x86_64-unknown-plan9`,
  `i686-unknown-plan9`, `aarch64-unknown-plan9`, `riscv64gc-unknown-plan9`), about 115 MB;
- `out/$objtype/rust-tools-T.tgz`: rustdoc, rustfmt, cargo-fmt, clippy-driver,
  cargo-clippy, about 140 MB; on amd64 also rust-analyzer
  (`scripts/build-rust-analyzer.sh`) and its proc-macro server (`libexec/`), 170 MB;
- `out/$objtype/rust-src-T.tgz` (amd64): std's sources (`./x dist rust-src`), which
  rust-analyzer reads, 10 MB.

On 9front, with 9space's gcc (`/$objtype/gnu`, from `GCC_DIR`) installed (rustc links with
its gcc):

    cd / && tar xzf rust-x86_64-unknown-plan9.tgz && tar xzf rust-tools-x86_64-unknown-plan9.tgz
    bind -b /amd64/gnu/bin /bin; bind -b /amd64/rust/bin /bin
    cargo new hello && cd hello && cargo run

cargo needs the CA roots in `/sys/lib/tls/ca.pem` for crates.io. `tests/tools.sh` unpacks
the archives in the guest and uses rustc, cargo, rustdoc, rustfmt and clippy there, and
rust-analyzer where it is built (`analysis-stats` on a crate with a derive macro). To put
the unpacked tree on the install CD instead: `RUST_OUT=$RUST_DIR/out/amd64` for
the tree's `sys/src/build/host/guest/mkiso.sh`.

