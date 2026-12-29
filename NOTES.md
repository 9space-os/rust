# 9front-rust — Log

Goal: Rust for 9front, first as a cross compiler (Linux → 9front amd64, core/alloc/std),
std **natively on Plan 9's libc** (`libc.h`, `/amd64/lib.gcc/libc.a`), not on APE.
Later: rustc/cargo natively on 9front, 386.

## Trees (each its own git repo, branch `plan9`)

- `rust/`: rust-lang/rust main (1.101-dev). `bootstrap.toml` (template: `bootstrap.toml.example`,
  `$GCC9` = `../9front-gcc`): LLVM from Rust's CI (`download-ci-llvm`, no LLVM change needed),
  `deny-warnings = false` (std has an unfulfilled lint expectation independent of the port,
  `ineffective_unstable_reexports` in `lib.rs`; check own warnings in the log).
- `libc/`: rust-lang/libc, branch `plan9` of `libc-0.2` (= 0.2.191, the version std uses).
  `library/Cargo.toml` patches `libc` to `../../libc`.
- `llvm-project/`: still unused (for the native phase).

Build: `cd rust && ./x build --stage 1 library --target x86_64-unknown-plan9`
(stage-1 compiler ~4 min, std ~1 min). Program:
`PATH=../9front-gcc/build/amd64/cross/bin:$PATH rust/build/host/stage1/bin/rustc --edition 2024 --target x86_64-unknown-plan9 x.rs`.
In the guest: `tests/guest.sh -f prog... -- 'rc line' ...` (via `../9front`'s `boot-cli.sh`).

## Target x86_64-unknown-plan9 (Part 1)

- `Os::Plan9`, no family (`cfg(unix)` off). LLVM triple `x86_64-unknown-plan9`: unknown
  OS = ELF + System V ABI, like 9front-gcc. Static, `RelocModel::Static`, no PIE,
  `has_thread_local: false`, inline stack probes, `panic=abort` for now.
- Linker = 9front-gcc's `x86_64-pc-plan9-gcc` (linker script `/amd64/plan9.ld` from the driver):
  `-nodefaultlibs` (otherwise APE: `-lap`), instead we pass `-Wl,--wrap=main` ourselves and `-lgcc -lc` late.
  With `-nodefaultlibs`, `crtbegin.o/crtend.o` stay (unwind tables via `.init_array`).
  libgcc's `__wrap_main` (9front-gcc) sets up the FPU like POSIX (9front's kernel otherwise traps on
  1.0/0.0) and calls `.init_array`, then `main`.
- `bootstrap`: target in `STAGE0_MISSING_TARGETS`; `std/build.rs` knows `plan9` (otherwise
  `restricted_std`).

## libc crate (`src/plan9.rs`)

- Types as gcc sees them: `long` = 64 bit, `ulong` = 32 bit (u.h under `__GNUC__`),
  `malloc(ulong)` → allocations ≥ 4 GiB fail. Kernel semaphores are `s32int`
  (port fix in the kernel), `<libc.h>` still says `long*` → Rust `*mut c_int`.
- `await` is a keyword in Rust → `await_` with `link_name`.
- mem*/strlen with `size_t` (rustc checks the runtime symbols against their canonical signature).

## std (`library/std/src/sys/*/plan9.rs`, `pal/plan9/`)

- **Threads = procs** `rfork(RFPROC|RFMEM|RFNOWAIT)`. RFMEM shares everything except the
  stack segment; Rust hands references to stack data to other threads (scoped threads, mpmc
  with packets on the stack) → every thread, `main` too, runs on shared memory.
  `main`: libgcc's `__wrap_main` calls the weak `__plan9_mainstack` (hook from 9front-gcc's
  pthreads), std defines it (`pal::init` references it, otherwise the linker would not pull the object
  from the rlib) and ends with the result via `exits`. Model for the whole mechanism:
  9front-gcc `compat/lib/pthread.c` (rfork in asm, child inherits only R14/R15, runs under
  `PRIVTOP` on its copy of the stack segment, ends there → stack free for `join`).
- **Stacks with a gap** (stack overflow went unnoticed with malloc stacks): each stack its
  own segment (`segattach(SG_CEXEC, "memory", va, 64 MiB)`, pages only on access), with
  1 MiB unmapped in between. A segment that a proc attaches later is not seen by the others
  → `main`'s proc attaches 64 slots before there are any threads (1 GiB below the stack segment, going
  down). Release: `segfree`. More threads or > 64 MiB: malloc stack without gap. Overflow:
  kernel `suicide: sys: trap: fault write addr=…`, proc Broken (notes run on the stack, which
  is gone → no Rust message possible). 9front allows 250 user segments (NSEG = SEG1+250).
- **Beware fork**: slot segments are SG_SHARED, shared even without RFMEM → an `rfork` without
  RFMEM (Command) must take the child off the stack immediately (as with threads).
- **Futex** from semaphores: queue per hash bucket (spinlock), each thread waits on
  its own semaphore (`ThreadData`, libc malloc, shared). Timeout `tsemacquire` (ms,
  rounded up), a note interrupts → spurious wakeup. On top of that std's futex Mutex/Condvar/RwLock/
  Once/Parker.
- **TLS**: one `privalloc` slot (lives on the private stack segment) → `ThreadData` → table
  with 1024 keys. The child inherits the copy of the slot → zero it first. Destructors at thread end
  by itself (guard "retained" like Xous/Hermit).
- **Errors** are strings: `io::Error::last_os_error()` → `Error::new(kind, errstr)`,
  `kind` from the kernel/file server messages (`port/error.h`). `raw_os_error()` = None.
- **Exit**: `exit(0)` → `exits(nil)`, otherwise `exits("<code>")`. Other threads via
  `/proc/n/ctl kill`; if a thread ends the program, `main`'s proc gets the status as a note
  (unhandled → ends with the text as status), so that the parent process sees it.
  `abort` = status `abort`. Note "sys: write on closed pipe" is ignored (like SIGPIPE).
- Time: `Instant` = `uptime()` (ns since boot), `SystemTime` = `nsec()`. Randomness `/dev/random`.
  Parallelism: lines of `/dev/sysstat`. `sleep` in ms, rounded up.
- malloc returns 8-byte alignment (Bhdr 8 + Tag 8?) → larger via `mallocalign`.

## std Part 2: fs, env, processes, network, unwinding (2026-10-29)

- **fs**: `open`/`create` (create on an existing file truncates → `create` without truncate = open, otherwise
  `create|OEXCL`, race → open again), stat(5) `Dir` as FileAttr (uid/gid/muid, qid via
  `os::plan9::fs::MetadataExt`), `dirread` piecewise. No append mode in open → seek to the end
  before every write. rename = wstat of the name only within the same directory (comparing the qids of
  the parents), replaces nothing → remove the target first; across directories: copy the file (permissions,
  times) + remove, directories: CrossesDevices. No links, locks, fsync (Ok).
- **`fd_view`**: std assumes `File`, `TcpStream`, … are exactly one `RawFd` in size → extra state
  (append, timeouts, UDP peer) in a table per descriptor (`sys::fd::FdState`), deleted in
  `OwnedFd::drop`, set by everyone who makes a descriptor.
- **close-on-exec**: pipe(2)/dial give none; `open("#d/N", mode|OCEXEC)` returns a copy with
  OCEXEC (devdup returns the channel itself, fd2path stays the old name). `dup(a, b)` clears
  OCEXEC on b (`f->flag[fd] = 0`).
- **env**: `/env` files; an inner `\0` (rc lists) stays, `split_paths`/`join_paths` split on `\0`
  (`$path`). `current_exe`: argv[0], without `/` via `$path` (Plan 9 does not know the program name).
- **Processes**: `rfork(RFPROC|RFFDG|RFREND[|RFENVG|RFCENVG])` via asm (`rfork_run`), child immediately on
  its stack segment (the slots are shared even without RFMEM!), no allocation/locks in the child
  (memory copy, malloc lock possibly held). Exec errors via OCEXEC pipe. Program lookup in
  `$path` like rc. Waiting: every thread reads `/proc/<spawner>/wait` (one per spawner, results
  for others in a table) → `wait` from any thread. Limit: child of a finished thread is
  orphaned (Plan 9 does not pass children on). `try_wait`: Plan 9 has no zombies → `/proc/pid` gone
  = finished. ExitStatus = Waitmsg text (Copy → `[u8; ERRMAX]`), `code()` = number after ": ".
- **Network**: dial/announce/listen/accept. fd2path of an announce ctl is `/net/tcp/clone` → reopen the ctl
  by name. UDP with `headers` (52 bytes). Timeouts via `alarm` (note "alarm" is swallowed in the
  handler). `shutdown(Write)` = ctl `close`. Names via `/net/cs`. The test guest lacks
  loopback: `ip/ipconfig loopback /dev/null 127.1`.
- **Unwinding**: `panic=unwind` default; libgcc's unwinder (unwind-dw2-fde in libgcc.a, crtbegin.o
  registers `.eh_frame`), `unwind`/`panic_unwind`/personality like unix. Backtraces: submodule
  `library/backtrace` (branch `plan9`): libunwind trace, gimli reads `/proc/<pid>/text`.

## cargo for 9front (Part 3, 2026-10-29)

`scripts/build-cargo.sh` builds cargo (`rust/src/tools/cargo`, branch `plan9`) for
x86_64-unknown-plan9; `tests/cargo.sh` tests in the guest: `--version`, `new` (libgit2), `search`
(crates.io API: curl + rustls), `fetch` (index, downloads, unpacking, sqlite), all ok.
Without rustc on 9front, an rc script gives the answers of the stage-1 rustc (`-vV`, `--print`).

- **C libraries via APE: ape9** (`scripts/ape9.sh`, `ape9/`): libap, libbsd, 9front-gcc's
  libapecompat (without `pthread.o`, which defines `__plan9_mainstack` like std) with **every
  defined symbol renamed** `__ape_<name>` (objcopy `--redefine-syms`, 1000+ symbols);
  the crates' C libraries likewise: `scripts/ape9-ar` is the cc crate's `ar` and
  renames the archive afterwards. So APE's `open`, `read`, `malloc`… do not collide with libc's. APE's
  `malloc.o` is dropped (malloc/free/realloc = libc's, one heap; aligned_alloc &c. in
  `ape9init.c` via `mallocalign`). `ape9init.c` (from `.init_array`) does what APE's `_main`
  would do: `_tos`, errno per proc (one `privalloc` slot), `_envsetup` (but without `_NOTIFY`: std has
  the note handler; via objcopy to `__ape9_nonotify`), flush APE's stdio at exit (libc's
  `atexit`: Rust ends via `exits`). Link: `-u __ape9_init`, group of the libape9-*, then `-lc`
  again (ape9 sits behind `-lc`).
- **APE's `select` is unusable** in a Rust program: it forks copy procs (without
  RFMEM) on the running stack, which is shared here (stack slots are SG_SHARED), attaches
  its buffer segment only on the first call (other procs do not see it → fault),
  only one waiter. Replaced by `ape9/ext/buf.c` (`_startbuf`, `_readbuf`, `_closebuf`,
  `select`, `poll`): copy procs RFMEM|RFFDG via std (`__plan9_rforkproc`: own
  stack segment, registered as a thread → ends with the program), buffer from malloc,
  any number of waiters on their own semaphores. The copy proc closes all foreign
  fds (RFFDG copies the shared fd table of all threads → kept e.g. the server socket
  of another thread open, no EOF), with raw calls (`_fdinfo` is shared).
- ape9/ext/posix.c: fsync, getsid/getpgid, utimes, getpwuid_r/getpwnam_r, fchown (no-op),
  posix_fallocate (ftruncate), **getsockopt** (APE's returns -1 without errno → curl read a stale
  `errno` = EAGAIN as a connection error; SO_ERROR=0). ape9/ext/pthread.c: mutexes only
  (Drepper + semaphore, recursive per proc) for sqlite. ape9/include: supplementary headers
  (`#include_next`): poll.h, unistd.h, sys/socket.h (HAVE_SOCK_OPTS, fd_set), netinet/in.h …
- libc crate: APE's POSIX types (off_t, fd_set, sockaddr, …) and errno values (APE: EINVAL=12,
  ENOMEM=23!) for the bindings of the C libraries.
- **Crates** (`patches/crates/*.patch`, `scripts/crates-patch.sh apply` → `crates/`,
  `cargo-plan9.toml` = `[patch.crates-io]`; `cargo update -p libc` after patch changes):
  getrandom 0.2/0.3/0.4 (`/dev/random`), ring (Linux ABI list: SysV + ELF → asm), rustls-
  native-certs (`/sys/lib/tls/ca.pem`), rustls-platform-verifier, curl (socket via
  `__ape_socket`, no socket2; curl-sys with **rustls** instead of OpenSSL, ring instead of aws-lc),
  curl-sys (no threaded resolver, no Unix sockets/socketpair, `CURL_CA_BUNDLE`),
  libgit2-sys (without TLS/SSH — git via curl through git2-curl —, without threads, poll, NO_MMAP),
  libssh2-sys empty, libsqlite3-sys (without mmap/WAL/extensions/worker; locks with
  "unix-dotfile" via SQLITE_EXTRA_INIT, APE's fcntl has no record locks), git2, tar
  (like wasm32, but set permissions), url (file paths), filetime, home, is_executable,
  gix-sec (`/dev/user`), gix-config-value (`/usr/<name>`). Environment: `LIBZ_SYS_STATIC=1`
  (APE's zlib.h is old).
- cargo itself: cargo-util (exec_replace = spawn+wait, read2 with two threads, paths),
  cargo-credential (`/dev/cons`), terminal without escapes, job (note group), flock (Plan 9 has
  no locks → like a file system without), FileId, `$path` instead of `PATH`.
- std fix: `Path::is_absolute` (Plan 9 was not in the unix-like list).
- **CA roots**: 9front checks TLS with thumbprints, has no CA bundle: cargo expects
  `/sys/lib/tls/ca.pem` (or `http.cainfo`). For the tests, the host's.
- After every std rebuild: `rm -rf tests/out/cargo-port` (otherwise "possibly newer version of
  crate std"), and always build std for both targets (otherwise one is missing from the sysroot).

## APE alongside the native libc, without ape9 (Part 4, 2026-10-29)

The user wanted C from crates to link without ape9 renaming. Solved the other way round: the
**native libc** is renamed, APE stays as it is.
- 9front (branch `gcc`): 9front-gcc's compat is in APE (`sys/src/ape/lib/ap/gnu`,
  `sys/src/ape/lib/musl`, headers under `__GNUC__`); `libp9.a` (`scripts/build/libp9.sh`, post
  step of libc): libc.a with all names as `__p9_*`; `ap/gnu/native.c`: `__ape_attach`
  (constructor 101: `_tos`, errno/`_privates` in privalloc slots, `_envsetup` without notes),
  `__ape_exit`; empty `libm/libpthread/librt/libdl.a`. 9front-gcc now links only `-lbsd -lap`
  (no libapecompat), build in `../9front-gcc/build-gcc` against `../9front-gccwt` (`GCC9BUILD`),
  until `gpu` merges the branch `gcc`.
- libc crate: every native function `#[link_name = "__p9_…"]`. Target: entry `__p9__main`,
  `--start-group -lp9 -lbsd -lap -lgcc --end-group`. std: `malloc`, `free`, `realloc`,
  `aligned_alloc`, `memalign`, `posix_memalign` (16 bytes, on libc's mallocalign; APE's malloc.o
  does not get into the link: one heap), `__ape_exit` in `end_program`.
- C/C++ of the crates: normal APE translation with `x86_64-pc-plan9-gcc`/`ar`; APE's pthreads
  run on std threads (`__plan9_thread_spawn`), select/poll via APE's new buffering.
- Found: APE's `uintptr_t` was `unsigned long long`, `size_t` `unsigned long` (curl ↔
  rustls-ffi; ape9's `-Wno-error=incompatible-pointer-types` had hidden it): for gcc now
  the compiler's types. After a rustc rebuild, build std for **both** targets in one run
  (`--target x86_64-unknown-linux-gnu,x86_64-unknown-plan9`), otherwise one is missing.
- **Rule for crate ports and own code:** native Plan 9 calls only via the libc crate
  or with `#[link_name = "__p9_…"]`. An own `extern "C" { fn open(…) }` silently ends up at
  APE's `open` (different flags: OCEXEC 32 means something else there); that is how it was in the getrandom ports,
  the tests ran anyway. `scripts/crates-patch.sh diff` reports such declarations.
- Tests: `tests/run.sh` 7/7 (new `cmain`, `cxxmain`: C and C++ from `tests/c`), `tests/cargo.sh`
  5/5 (version, new, search, fetch, refetch).

## rustc on 9front (Part 5, 2026-10-30)

`./x build --stage 2 --host x86_64-unknown-plan9 --target x86_64-unknown-plan9 compiler/rustc`
builds rustc for 9front: static, LLVM (build/llvm-plan9) built in, 575 MB with debug info.
- LLVM against the new APE: `SIGTRAP` was missing in APE; CMake's FindThreads guessed `-lpthreads`
  (its probes cannot link): told libap about threads. bootstrap had reset the submodule
  llvm-project to Rust's commit (`submodules = false`, gitlink to plan9).
- bootstrap: a target with its own `llvm-config` that runs on the build host
  (`scripts/llvm-config-plan9.sh`) gives `rustc_llvm` this one instead of the host's.
- Compiler: `rustc-main` takes `rustc_driver_impl` directly (no dylib); `dll_path` is the
  program itself (`current_exe`); memmap reads the file (like wasm); no ctrlc;
  `path_to_c_string` via `os::plan9`; libc, libloading (no dylibs: opening fails),
  getrandom 0.3.3 from `crates/` via `[patch.crates-io]`.
- **No proc macros** in a rustc on 9front (dylibs). Plan: proc-macro crates as small
  programs, the bridge (`Buffer` messages as with `cross-thread`) over a pipe.
- Linker on 9front: the native gcc of 9front-gcc (`out-gcc`, `x86_64-pc-plan9-gcc`), plus
  `/amd64/include`, `/amd64/lib.gcc` (with `libp9.a`), `/amd64/plan9.ld`, `/sys/include` of the
  tree with the new APE. The native gcc lacked `getpagesize` (libbacktrace now uses
  mmap), in its own object file (libiberty has its own).
- `tests/rustc.sh`: rustc --version, compiles `tests/std1.rs` in the guest and runs it:
  all ok (MEM=3072). `tests/guest.sh -d /guest/dir=hostdir` copies directories.

## cargo build on 9front (Part 6, 2026-10-30)

`tests/cargo-build.sh` (rustc, cargo, native gcc, headers/libraries of the gcc tree in the guest;
`CMDWAIT` high: boot-cli otherwise waits 60 s per line): `cargo new` + `cargo build` + run ok,
`itoa` from crates.io ok. Found: jobserver 0.1.34 fell back to its wasm stub (`configure`
→ panic) → jobserver only in-process; 9front's kernel checks the buffer address even for 0 bytes
(empty slice: 0x1) → std `buf_ptr`; incremental rustc needs locks → plan9: without locking
(like cargo); rustc finds its sysroot via its own path: as `/bin/rustc` (bind) that would
be `/` → on plan9 fall back to `/$cputype/rust` (rustc_session::filesearch).
- serde (build script), release build: green (`tests/cargo-build.sh` 6/6, 4 CPUs, ext4 image,
  ~2 min). Found along the way: libstdc++ without TLS → `call_once` deadlocks with several CPUs
  (LLVM's pass initialization; 9front-gcc: HAVE_TLS via emutls); ext4srv `truncate` to the same
  length and `qid.vers` unchanged on writes (the kernel started freshly built
  programs with old text: invalid opcode) — both fixed in the 9front branch gcc; guests with
  4 CPUs (`SMP`), trees on an ext4 image (`guest.sh -D`). Earlier: in the second diagnostic run rustc was `Ready` (computing), cargo's `PREAD`
  procs are APE's copy procs of the curl connections. Rather very slow than a deadlock: measure
  (time for serde in the guest, `-Z time-passes`), check the allocator (everything via mallocalign 16?).
  Log: `logs/cargo-dbg-serde-hang.log`.
- **File locks with DMEXCL** (2026-10-30): `std::os::plan9::fs::lock_file(path, wait)` returns
  a `FileLock`: the file opened alone as an exclusive-use (DMEXCL) file; a second
  open fails ("file is locked" gefs/cwfs/ramfs, "file locked" hjfs → `WouldBlock`),
  `wait` retries every 100 ms. New lock files are created with DMEXCL (create), old ones get
  it via dirfwstat and are reopened. No shared locks (shared = exclusive).
  - open(5): the server may break the lock of an unused file (cwfs `TLOCK` 5 min,
    hjfs `EXCLDUR` 300 s, after that even reading/writing by the holder fails there; gefs counts
    only references). Like upas' `trylock`, a thread of the lock reads one byte every minute;
    drop ends it (Condvar) and then closes the file (hint from a side agent).
  - 9front's ext4srv does not know DMEXCL (the bit does not stick): after a wstat attempt
    `lock_file` returns the file without a lock (like upas: "live without the lock"), no hang.
    In the gcc branch (9front-gccwt) ext4srv now holds DMEXCL (inode flag UNRM, one open at a
    time, "file is locked"): the cargo guests (`PLAN9=../9front-gccwt`) really lock.
  - std's `File::lock*` stay `Unsupported` (a lock here needs the open itself).
  - cargo (`util/flock.rs`, `mod plan9`): only cargo's own lock files (`.cargo-lock`,
    `.cargo-build-lock`, `.cargo-artifact-lock`, `.package-cache`, `.package-cache-mutate`,
    `.lock` of the build units) get DMEXCL; data files (`Cargo.lock`,
    `credentials.toml`, `.crates.toml`, packages) do not: DMEXCL would stay on them, and cargo opens
    `Cargo.lock` twice in the same process. A process shares its locks of a file (one
    table `HELD`), otherwise it would lock itself out; waiting outside the table, "Blocking" as
    usual. Not writable → without lock.
  - rustc (`flock/plan9.rs`): close the previously opened file, then `lock_file(p, false)`.
  - Test: `tests/lock.rs` in `tests/run.sh` (ramfs: exclusive, wait until drop, old file becomes
    DMEXCL, drop immediately; `/tmp`: as the server has it); by hand on ext4srv (gcc branch): exclusive like ramfs, e2fsck ok.
- `abort` from C: `__plan9_abort` in std ends the other procs, the aborting one ends with
  `ud2` and stays Broken (APE `gen/abort.c`). Tested (`cexit-abort`). acid does not read the
  ELF symbols of the gcc port ("no symbol information"): PC from `/proc/N/status`/acid,
  on the host `addr2line -e binary PC`.

## Proc macros as programs (Part 7, 2026-10-30)

Plan 9 has no dylibs; a proc-macro crate for a plan9 host becomes a static
program, rustc talks to it over stdin/stdout (`library/proc_macro/src/bridge/remote.rs`).
- The bridge exchanges only `Buffer`s anyway (handles as numbers, symbols as strings), like the
  cross-thread strategy; `RemoteStrategy` sends them through a pipe: `R` (index, input),
  the program asks back with `D` (rustc: `Dispatcher::dispatch`, reply `r`), result `O`.
  Names and kinds of the macros are in the metadata; the program reports only the count (`L`).
  Nested runs (expand_expr) get a second instance. stdout of the macro → stderr.
- Compiler: harness generates `#[rustc_main] fn main() { serve(_DECLS) }`; `entry_fn` for plan9
  proc-macro; link as `StaticNoPicExe`, no export list, `--undefined` of the metadata symbol
  (otherwise `--gc-sections` throws `.rustc` away); `invalid_output_for_target` allows it;
  `rustc_metadata` loads with `remote::load`. `Client` has a field `remote` on plan9.
- When cross-building rustc, bootstrap builds proc macros for the target too (dual proc macros): these
  are now these programs (only their metadata is needed).
- `tests/cargo-build.sh` 9/9: own derive/attribute/bang macro, nested macros
  (`expandexpr`: `TokenStream::expand_expr` on a macro of the same crate, three levels deep,
  so four instances of the program at once; a built-in macro `concat!` above it),
  serde-derive + serde_json (~5 min, 4 CPUs). On Linux the same macros: same output.
  `macrocrash` (10/10): an inner macro that panics (as on Linux: an error "proc macro
  panicked", "message: boom inside", the instance keeps running) and one that ends with `exit`
  (error "proc-macro program failed"; the dead instance does not go back into the pool, the
  next run gets a new one); the macros after that expand correctly (`assert!`s hold).

## 386: i686-unknown-plan9 (Part 8, 2026-10-30)

Cross (Linux → 9front 386), decision: SSE2 like Rust's i686 targets (`cpu = pentium4`); the
tree itself is `-march=pentium` (x87), the C ABI is the same. 9pc loads MXCSR with 0x1f80
(SSE exceptions masked), libgcc's `__wrap_main` sets the x87 control word as on amd64.
- Toolchain: `objtype=386 BUILD=$PWD/build-gcc OUTDIR=$PWD/out-gcc PLAN9=../9front-gccwt
  ./build.sh cross` in 9front-gcc (against the 386 tree, `CC=gcc ARCH=386 build.exe -D` in
  9front-gccwt; after that the next amd64 run there rebuilds everything: shared objects).
- Target `rustc_target/.../i686_unknown_plan9.rs`: data layout of i686-unknown-linux-gnu
  (System V i386: double and long long in structs 4-byte aligned, as gcc's), otherwise
  `base::plan9`. `bootstrap.toml`: `[target.i686-unknown-plan9]` (template), not in
  `build.target`: `./x build --stage 1 library --target i686-unknown-plan9` explicitly.
  After every compiler rebuild, build std for all targets (otherwise one is missing from the sysroot,
  E0463): `--target x86_64-unknown-linux-gnu,x86_64-unknown-plan9,i686-unknown-plan9`.
- std: the assembler in `pal/plan9/proc.rs` for x86 (`runon`, `rforkthread`, `rforkrun`):
  system call `INT $64`, number in AX, arguments from 4(SP); on 386 the child gets all
  registers of the parent (forkret: POPAL of the copied Ureg), AX = 0, so ESI/EDI
  instead of R14/R15. The stack slots stay (only SEG1–SEG4 free per proc: ≤ 4 slots of 64 MiB,
  from 0x80000000 downwards). libc crate: `usize_` = `c_ulong`, `jmp_buf` 6 words on 32 bit.
- `objtype=386 tests/run.sh`: all 12 ok in the 9pc guest (qemu-system-i386, 4 CPUs), first try;
  outputs in `tests/out/$objtype`, log `logs/guest-tests.386.log`.
- Stack: 9front programs on 386 start with only 4-byte alignment (kernel, notes; the
  tree `-mincoming-stack-boundary=2`). LLVM assumes 4 for i686 with unknown OS anyway
  (16 only for Linux, Darwin, kFreeBSD, 64 bit) and aligns frames with 16-byte data itself
  (`andl $-16, %esp`, checked); the `S128` in the data layout is only a hint (one
  different from LLVM's would be an error for rustc).
- **cargo for 386** (`objtype=386 scripts/build-cargo.sh`, `objtype=386 tests/cargo.sh`: 5/5
  in the 9pc guest: version, new/libgit2, search/curl+rustls, fetch/sqlite, refetch). Two
  C errors, both `-Wincompatible-pointer-types` (an error since gcc 14) from one cause: gcc
  for i686-pc-plan9 had `size_t` = `unsigned long` (gcc's default, like Plan 9's `usize`),
  but `uintptr_t` = `unsigned int` (glibc stdint.h for 32 bit). curl's `rustls.c` takes
  `uintptr_t *` for rustls-ffi's `size_t *` (as on amd64 before APE's stdint fix). Fixed at
  the root: 9front-gcc `i386/plan9-386.h` INTPTR/UINTPTR_TYPE `long` (like size_t and u.h's
  `uintptr`; same size, no ABI change), APE's `inttypes.h` PRI*PTR `l` for it (only
  under `__plan9__`: the tree itself builds with gcc -m32, where it stays int). libgit2 took
  `__builtin_uadd_overflow` (`unsigned int *`) when `SIZE_MAX == UINT_MAX`: now
  the type-generic `__builtin_add/mul_overflow` (crate patch).
- **rustc native on 386**: native gcc for 386 (`objtype=386 BUILD=… OUTDIR=$PWD/out-gcc
  PLAN9=../9front-gccwt ./build.sh hostlibs native plan9` in 9front-gcc, the linker in the guest);
  LLVM `objtype=386 scripts/build-llvm.sh` (`build/llvm-plan9.386`, `cmake/plan9.cmake` by
  `$objtype`), `objtype=386 scripts/llvm-config-plan9.sh`, `llvm-config` in
  `[target.i686-unknown-plan9]`; then `./x build --stage 2 --host i686-unknown-plan9 --target
  i686-unknown-plan9 compiler/rustc` and `library` likewise: static, 32 bit, 522 MB with
  debug info. Without a change to the compiler. `objtype=386 tests/rustc.sh` 3/3,
  `objtype=386 tests/cargo-build.sh` 10/10 (all stages as on amd64, also proc macros as
  programs, nested and crashing; serde-derive 2 min 18 s, 4 CPUs, 3 GB).
- After rebuilding the stage-1 compiler (new target), the stage-2 std for amd64 was missing: rebuild the
  whole amd64 chain (stage 2 rustc for plan9, library).
- `./x build --stage 2 library --host T --target T` removes the stage-2 std (and the stage-1
  sysroot) of the other plan9 targets: before `tests/rustc.sh`/`cargo-build.sh` of an architecture
  build its stage-2 library, afterwards `./x build --stage 1 library --target …` for all (otherwise
  E0463 in `run.sh` and cargo).

## std test suite in the guest (Part 9, 2026-10-30)

`./x test library/std --target x86_64-unknown-plan9 --no-doc --no-fail-fast` with
`runner = tests/std-runner.sh` in the `[target.*-plan9]` of `bootstrap.toml`: cargo calls it with
each test program; it boots a guest of its architecture per program (`file`: 386 or
amd64), `/tmp` on ext4, loopback `127.1` and `::1`, 900 s limit, and returns output and status
(`STDTEST_LOG`: all guest logs).
- Two copies of std in the unit test program (the one under test and the sysroot's via libtest):
  the assembler is now naked functions (mangled, each copy its own; `threadstart` via
  `sym`), the C exports (`malloc` &c., `__plan9_*`) have `no_mangle`/`export_name` only except
  `cfg(test)`, `PRIVTOP`/`MAIN_PID` one instance (sgx' pattern: `export_name` +
  `linkage = "available_externally"` in the test). `current()` takes ThreadData only with the
  own pid: the private slots of a proc are a copy of the parent proc's (rfork).
- std corrections: `Instant` signed (nanoseconds, i64 seconds range like
  timespec: `Instant - 10 years` did not work); `OpenOptions` checks like unix (messages,
  append+truncate); `set_times` sets the mtime, atime silently skipped (stat(5): a wstat does not
  change it; variant "compatible", described in `os::plan9::fs`); `remove_dir_all`
  like `rm -r` (read completely, then delete: otherwise entries shift, 32768 files);
  `ExitStatus::code` like APE's wait (number, otherwise 1, note → none); NUL in the program name
  `InvalidInput`; "malformed address" `InvalidInput`; `read_buf` of sockets without prior
  initialization; `Socket::as_raw`.
- ext4srv (gcc branch): atime on creation; wstat length extends with zeros, truncates with
  zeroed block remainder; `rwrite` reads the length fresh from the inode (another fid changed
  it: the padding otherwise wrote over its data).
- Tests on plan9 `ignore`d with reason: symlinks/junctions (14 + 5), hard links, directory
  rename across directories, setting atime (3), TCP: half close (`shutdown_smoke`,
  `close_read_wakes_up`), reading back keepalive/ttl/hop_limit, linger, nonblocking, peek,
  Nagle; NUL in environment values (rc lists). On the test side: path separator `/`, rwlock limit like
  futex, `$path` instead of `PATH`, `env` = `rc -c 'cd /env; for(v in *) whatis $v'`, shell
  `/bin/ape/sh`.
- **Results** (2026-10-31): std amd64: unit 343 ok, 39 ignored, 2 failed
  (`multiple_connect_interleaved_*`, TCP under load), all 29 integration programs ok;
  std 386: unit 345 ok, 38 ignored, 0 failed (the two ext4srv tests only with
  the rebuilt 386 ext4srv), 29 ok. `./x test library/coretests library/alloctests`:
  amd64 and 386 without failures, without adaptation (core 2970 and 2969 respectively, 2 ignored as upstream;
  alloc 339/1494/643 and 338/1495/643 respectively, the two alloc_error programs).
- **Test hang under load: libgcc's unwinder without locks.** pstack showed a Broken
  proc in `__plan9_abort` ← `_Unwind_RaiseException_Phase2` (panic in a test thread):
  gthr-posix checks via a weak reference to `pthread_cancel` whether threads exist; that
  does not pull APE's pthread.o into the Rust program, the FDE lists stayed unlocked. Fixed in
  9front-gcc (`GTHREAD_USE_WEAK 0` in `gcc/config/plan9.h`). The `abort` of the test copy of std
  ended only its threads: main (sysroot std) waited forever.
- **Solved 2026-11-11: TCP under load** (formerly two open items: with 12 test threads
  `multiple_connect_interleaved_*` failed with "connection refused", "i/o on hungup
  channel", once "listen hungup"; and `connect` over loopback hung, reproduced with C in
  `tools/csstress.c`, `tools/csstress.rc`, also with the kencc kernel). Cause in 9front, in
  `devip.c:closeconv`: it set `inuse` to 0 before `tcpclose` ran, and that releases the
  conv lock in `tcpoutput`. If the ACK for the FIN arrived meanwhile, `Fsprotoclone` reassigned the
  connection, and the old `closeconv` afterwards set the state of the new owner to
  Idle: its `connect` slept forever. Fix in ../9front-gccwt (`gcc` 237bfdd4b, patch
  `patch-upstream/0025`, details there in MEMORY.md). After that with 12 test threads the
  network tests green in 6 of 6 runs (61 ok, ~1.1 s each; `logs/stdtest.net-fix*.log`), csstress with
  12, 24, 50 procs passes. std still chooses numeric addresses directly (`/net/tcp/clone`), cs
  is unnecessary for SocketAddr.
- **Solved: TCP half close.** 9front's ctl `close` also hung up the read side (`tcpclose`:
  `qhangup(c->rq)`), so `shutdown(Write)` ended both directions. The kernel's ctl
  `shutdown` (a FIN, the receive side stays open; the tree's 942d1df69) is what
  `shutdown(Write)` writes now (below: Kernel, tokio).

## Tests

- `tests/run.sh`: builds `tests/*.rs` and `tests/c`, runs in the guest, one line per test; state: all 7 ok.
- `tests/nostd.rs` (core, libc by hand), `tests/std1.rs` (args, scoped threads, Mutex under
  load, Condvar/timeout, Barrier, RwLock, channels rendezvous/buffered, TLS + destructor,
  sleep, SystemTime, HashMap, float format), `tests/overflow.rs` (overflow in main and thread
  → Broken): run in the guest (2026-10-29).

## async: mio and tokio (Part 10, 2026-10-31)

Plan 9 has no epoll/kqueue/poll for native fds, only blocking calls.
- **std** (`sys/net/connection/plan9/pump.rs`): a socket that is switched to nonblocking or
  peeked gets a pump: a reader proc into a buffer (stream 64 KiB, datagrams,
  accepted calls of a listener), a writer proc from a buffer (only with the first
  write: a read-only socket costs one proc). read/peek/recv/accept from that or
  WouldBlock, write into it; own fd (dup), when the last fd closes the reader is interrupted by
  note (`rust: interrupt`), the writer writes out. `shutdown(Write)` only after
  the buffered data, via the ctl opened at the call (a later open by name found the
  number already assigned to another connection). `os::plan9::net`: `readiness`,
  `set_ready_hook`, `connect_nonblocking` (ctl created, data opened right away, connect in the proc).
  Peek now works blocking too. `tests/nb.rs` (in run.sh).
- **mio** (`crates/mio-1.2.1`, `sys/plan9`): selector = list of changed fds + Condvar, the
  hooks register; `select` reads `readiness`. Waker, connect/bind via std (no socket before
  the connect). `tests/crates/mioecho`.
- **tokio** (`crates/tokio-1.54.1`): without socket2 on plan9 (no BSD sockets): no
  `TcpSocket`, linger/UDP options Unsupported, `peek_sender` via std's peek_from.
  `tests/crates/tokioecho`: multi-thread runtime, 20 echo clients with half close, sleep,
  timeout, channel, fs. `tests/async.sh` (both architectures).
- **Kernel** (9front-gccwt): TCP half close (ctl `shutdown`), a stale bypass pointer
  on loopback set up new connections (MEMORY.md there).
- Cost: one to two procs per nonblocking connection (9front's limit: conf.nproc).

## HTTP, HTTPS, DNS (Part 11, 2026-10-31)

- **hyper-util** (`crates/hyper-util-0.1.21`): the `HttpConnector` (client-legacy, used by
  reqwest) builds its socket with socket2 and tokio's `TcpSocket`; on plan9 it connects via
  `tokio::net::TcpStream::connect` (std's connect in the background). Local address: Unsupported;
  keepalive is not set (TCP's ctl `keepalive` is not in std).
- `tests/crates/httptest`: hyper server (HTTP/1.1 and HTTP/2, auto), hyper clients (http1,
  http2 with 10 streams), hyper-util's client (pool), reqwest (GET, POST 1 MiB, JSON, chunked,
  404, timeout, 20 simultaneous, HTTP/2).
- `tests/crates/tlsdns`: DNS via `/net/cs` (std and tokio `lookup_host`, localhost, an
  unknown name, 10 simultaneous), HTTPS with rustls (ring) against a local
  tokio-rustls server with rcgen certificate (HTTP/1.1, HTTP/2 via ALPN, 1 MiB, unknown
  issuer rejected) and to crates.io with the roots from `/sys/lib/tls/ca.pem`. Needs the
  network (QEMU's DHCP/DNS).
- 9front bug found: ndb/cs truncated error messages to 63 characters (`curerr[64]` in
  `rwrite`), with long names "name does not exist" was missing; fixed in the gcc branch.
- `tests/async.sh` runs all four (mio, tokio, http, tlsdns).
- Sporadic "early eof" in tokioecho (20 clients at once): with a full call queue
  (`Maxincall` 10), 9front's kernel set up a call with reset that the client already considered
  connected (its connect had finished): it read EOF immediately ("eof after 0", with
  `Fsnewcall: incall queue full`). Fixed in the gcc branch (9front-gccwt MEMORY.md): the call
  stays in limbo as on BSD/Linux with a full backlog. tokioecho checks it specifically: a
  std listener accepts nothing for one second, 30 clients connect (old kernel: 20
  read EOF).

## tokio::process and tokio::signal (Part 12, 2026-10-31)

- **std** `os::plan9::note`: `catch(name)` catches a note (exactly this name; not `sys: …`,
  `alarm`, `rust: …`): the program no longer dies from it, `Note::wait`/`take` count it
  (semaphore, `semrelease` in the note handler: no lock, no allocation). A note to the
  group (Delete, `notepg`) reaches every proc of the program; it is counted only in the proc
  of `main` (`proc::main_pid`), the others carry on. The kernel leaves out the sender
  of a `notepg` (`postnotepg`: `p == up`): whoever posts from main to its own group
  does not reach main. Plus fd traits for `ChildStdin/Stdout/Stderr` (like unix).
- **Limitation**: a caught note interrupts blocked system calls in all procs
  ("interrupted", `ErrorKind::Interrupted`). Unix mostly restarts them (SA_RESTART), Plan 9
  does not: std's own places (pump, parking, wait, read_exact/read_to_end) and tokio's
  child pipes retry, a single `read` of a program may see the error.
- **tokio::signal** (`signal/plan9.rs`): `ctrl_c()` = note `interrupt`,
  `tokio::signal::plan9::note(name)`; one thread per note waits on the semaphore and wakes a
  watch channel (like tokio's registry under unix; notes before looking coalesce).
- **tokio::process** (`process/plan9.rs`, after windows.rs): a waiter thread per child forks
  it itself and waits (std's `wait`): the Waitmsg goes to the forking proc, which thus lives
  until the child ends (a dropped child is also reaped). Pipes blocking in the
  blocking pool (`Blocking`, Plan 9 pipes are not pollable), retry on
  "interrupted". kill via `/proc/<pid>/ctl`. Cost: one proc per running child.
- `tests/crates/tokioproc` in `tests/async.sh` (in its own note group: `rfork s`, exec):
  output, exit status, 1 MiB through cat, kill, kill_on_drop, try_wait, 10 simultaneous, not
  found, std counting (once for the group), ctrl_c, a pipe across the note,
  plan9::note.
- **Listener closes synchronously** (found: `nb` "refused" on 386, red since Part 10): the
  reader of a pump blocks in `listen` and holds the announcement; `drop` only gave the note
  and returned, a connect following right away was still accepted and then closed
  (EOF instead of "refused"). Now closing waits for the reader to end; the note is sent again every
  10 ms (if it arrives before it is in `listen`, it fizzles), at most 5 s. The port
  is free when close returns, as under unix.

## Installation and tools (Part 13, 2026-10-31)

- **Rebase** of the gcc branch onto front 350266104 (27 commits from upstream, no conflicts;
  manifests regenerated, `news.c` gone): all three architectures build, run.sh and async.sh on amd64
  and 386 green.
- **rustdoc, rustfmt, clippy for 9front** (`./x build --stage 2 --host T --target T
  src/tools/rustdoc src/tools/rustfmt src/tools/clippy`): static like rustc, without the
  `rustc_driver` dylib: `extern crate rustc_driver_impl as rustc_driver` (rustdoc, rustfmt's
  bin, clippy-driver), where it is only needed for linking it is dropped (rustfmt's lib,
  clippy_utils); cargo-clippy gets `EXIT_FAILURE` from a small module instead of the whole
  compiler. bootstrap puts the rlibs of the compiler crates into the sysroot for plan9 (otherwise only
  rmeta: on Linux they are in librustc_driver.so). rustdoc: `Os::Plan9` in `clean/cfg.rs`,
  its own `flock` takes `os::plan9::fs::lock_file` (DMEXCL). Crates: stacker 0.1.21 (a
  stack from malloc like wasm/hermit: std finds its thread data via `_privates`, not via
  the stack pointer), dirs-sys 0.5.0 (`$home`, no XDG directories). The tools are in
  `build/x86_64-unknown-linux-gnu/stage2-tools/T/release` (stage2/bin is recreated by bootstrap every
  time). Stripped: rustdoc 165 MB, clippy-driver 169 MB, rustfmt 49 MB (amd64).
- **Installation** (`scripts/install.sh`): `out/$objtype/$objtype/rust` (bin, lib/rustlib/T/lib
  with rlib and rmeta: bootstrap builds std with `-Zembed-metadata=no`, without the rmeta
  rustc finds no metadata; README) and two archives for optional installation,
  paths from `/`: `rust-T.tgz` (rustc, cargo, std, 117 MB) and `rust-tools-T.tgz` (150 MB).
  std from the stage-1 sysroot (the same files as stage 2, which bootstrap lifts up; a
  stage-2 build for one target removes the std of the others). On the install CD only on
  request: `RUST_OUT` for 9front-gccwt's `stage-dist.sh` (`rustproto`).
- `tests/tools.sh`: unpacks the archives with 9front's tar in the guest, then rustc/cargo/rustdoc/
  rustfmt/clippy --version, cargo build/run, cargo fmt (--check red before, green after),
  cargo clippy (needless_return), cargo doc, cargo test with unit and doc test.

## arm64: aarch64-unknown-plan9 (Part 14, 2026-10-31)

- **Toolchain**: 9front-gcc now supports `aarch64-pc-plan9` (cross and native, `/arm64/gnu`; NOTES
  there): char signed, no outline atomics, crt*.o without unwind tables. In the
  gcc branch: `arm64/plan9.ld` collects `.init_array`/`.gcc_except_table`, APE's `fenv.h` has
  arm64's values.
- **Target** `aarch64_unknown_plan9.rs`: data layout of aarch64-linux-gnu, `+v8a` without
  `+outline-atomics`, linker `aarch64-pc-plan9-gcc`. `core::ffi::c_char` is `i8` on Plan 9 on every
  architecture (7c, jc; gcc's DEFAULT_SIGNED_CHAR). libc: `jmp_buf` 22 words.
- **std**: `proc.rs` runon/rforkthread/rforkrun in AArch64 (number in R0, argument at 8(SP),
  `SVC #0`; the child gets all registers, R0 = 0: privtop and argument in x26/x27 like APE's
  pthread.c). The stack slots fit in arm64's 32 GiB address space (EVASHIFT 36). Nothing else.
- **Guest**: QEMU virt under TCG, one processor (`tests/guest.sh`: 9front's qemu kernel does not start
  any others, MEMORY.md of the tree); the ext4 disk as virtio-blk-pci 1.0 (`/dev/sdG0`, sdF0
  is u-boot's FAT). Pitfall: the guest boots `arm64/9qemu.u`, which only `build-boot.sh` renews —
  with the old one tokio ran without TCP `shutdown` (EOF, incomplete HTTP requests).
- **Results**: run.sh 13/13, async.sh 5/5 (mio, tokio, http, tlsdns, proc), cargo.sh 5/5
  (cargo built from Linux), rustc.sh 3/3 (rustc native: LLVM with AArch64 backend,
  `objtype=arm64 scripts/build-llvm.sh`, 15 min for rustc and the tools).

## riscv64: riscv64gc-unknown-plan9 (Part 15, 2026-11-10)

- **Toolchain**: 9front-gcc's `riscv64-unknown-plan9` (rv64gc, lp64d, medany, `-mno-relax`, char
  signed), against the tree `../9front-riscv` (branch riscv, rebased onto gcc 82ddeb288). The
  old cross gcc (branch riscv, 21.10.) still had the compat headers in the prefix,
  which have since moved into the tree's APE: `max_align_t`/`lldiv_t` twice. Rebuilt from the branch
  gpu (`objtype=riscv64 PLAN9=../9front-riscv ./build.sh cross`; the old one is in
  `build/riscv64.2026-10-21`); with it also `GTHREAD_USE_WEAK 0` (simultaneous panics).
- **Target** `riscv64gc_unknown_plan9.rs`: data layout of riscv64gc-linux-gnu,
  `+m,+a,+f,+d,+c,+zicsr,+zifencei,-relax` (nobody sets gp), `CodeModel::Medium`, lp64d,
  linker `riscv64-unknown-plan9-gcc`. libc: `jmp_buf` 26 words (sp, pc, s0-s11, fs0-fs11).
- **std**: `proc.rs` runon/rforkthread/rforkrun in RISC-V (number and result in s0,
  argument at 8(sp), `ecall`; the child gets the whole Ureg, s0 = 0: privtop and argument
  in s1/s2 like APE's pthread.c). Stack slots fit (USTKTOP 256 GiB, Sv39).
- `bootstrap.toml`: the cross gccs are now in `9front-gcc/build/` (no longer
  `build-gcc/`); `tests/run.sh` needs `GCC9BUILD=…/9front-gcc/build` for that.
- **cc crate** (1.4.3 cargo, 1.10.0 async tests, 1.11.1 GUI tests; `patches/crates/cc-*.patch`):
  for riscv64, `-march=rv64gc -mabi=lp64d` exists only under Linux, FreeBSD, NetBSD (…), otherwise
  `-mabi=lp64` (soft float): ring's C objects did not link ("can't link soft-float modules with
  double-float modules"). `plan9` into the list.
- Pitfall: after rebuilding the stage-1 rustc (same version line), cargo keeps using the old
  host artifacts (build scripts): E0460/E0463. Delete `target/release` of the test crates and
  `tests/out/cargo-port/release`.
- **Result** (QEMU virt, TCG, 4 harts, `GCC9BUILD=…/9front-gcc/build`): run.sh 13/13,
  async.sh 5/5 (mio, tokio, http, tlsdns, proc), cargo.sh 5/5 (cargo built from Linux,
  `objtype=riscv64 scripts/build-cargo.sh`). No native rustc (LLVM for riscv64).
- **std test suite** (`./x test library/std --target riscv64gc-unknown-plan9 --no-doc
  --no-fail-fast`, `STDTEST_TIMEOUT=2400`): `std-runner.sh` recognizes arm64 and riscv64 (`file`),
  riscv64 boots `../9front-riscv`; `guest.sh -D`: the ext4 disk as virtio-blk-pci 1.0 like
  arm64, in the riscv64 guest `/dev/sdF0` (without u-boot's disk). Fixed on the side: `-D` with a
  directory on another file system copied to `d1/<name>/` (the failed
  `cp --link` had already created `d1`). Result: all 29 integration programs ok
  (`tests/time.rs` 1418 s under TCG); unit program 341 ok, 39 ignored, 1 failed
  (`net::tcp::tests::connect_error`: "connection timed out" instead of "refused"), then
  `fs::tests::concurrent_recursive_mkdir`, `fs::tests::read_large_dir`,
  `net::tcp::tests::close_readwrite_smoke` hung until the limit; only hart 0 of the guest was running
  (~90 %), the other three stood still. Clarified (2026-11-10): the two fs tests do not hang,
  they are just slow under TCG (`read_large_dir` alone 289 s). `close_readwrite_smoke` hung
  on all architectures: since `shutdown(Write)` half-closes, `shutdown(Read)` did nothing on a
  blocking socket. Now in std: all descriptors of the conversation in the process
  (`#p/<pid>/fd`) read the end (`FdState.read_shut`, a dup copies it); `shutdown_smoke`
  runs, `close_read_wakes_up` stays `ignore` (a reader already blocked in the kernel is not
  woken). `connect_error`: 0.0.0.0 went to the default route (SYN without reply);
  the unspecified address is now loopback as under unix and in Go's net on Plan 9.
  In parallel, network tests still hang on the TCP bug under load (below), one after another all green.
  After that unit program riscv64: 346 ok, 0 failed, 38 ignored, in 2558 s (the two
  fs tests alone ~25 min; just within `STDTEST_TIMEOUT=2400` + the 300 s of guest.sh);
  `std-runner.sh` now uses 3600 s for riscv64 when `STDTEST_TIMEOUT` is not set.
- After that (2026-11-10) everything rebuilt: 9front-gccwt (gcc, rebased) amd64/386/arm64 built, the
  cross gccs amd64/386/arm64 from branch gpu against it (old ones in `build/<arch>.2026-11-04`),
  rustc/std were current. run.sh amd64 13/13, riscv64 13/13.

## Rust 1.102: rebase onto upstream, patch series (Part 16, 2026-11-10)

- **rust** `plan9` from `ce37c4ff837` (1.101, 29.10.) rebased onto `origin/main` `6f1c7ee0ec0` (1.102,
  10.11., 1737 commits further): 24 commits, two conflicts. `hop_limit` in the TCP
  and UDP tests is now built by upstream only for unix and Windows: our `ignore` goes away. The
  gitlinks of the submodules at the rebase to upstream's state, then one commit with cargo and
  llvm-project on their `plan9`; the commit that only set cargo's gitlink is dropped.
  `Cargo.lock` from upstream on conflicts, regenerated by cargo. Backup of the old
  branches: `plan9-2026-11-10` in all five repositories.
- **cargo** (3 commits) onto `c07ac2c4d`, **llvm-project** (1 commit) onto `0a5579eb649d`
  (Rust's `rustc/23.1-2026-07-22`), without conflict; **backtrace** and **libc** (0.2.191,
  `libc-0.2` unchanged) stayed.
- **stacker**: rust requires 0.1.24, our patch was for 0.1.21 (unused, "patch was not
  used"): `crates/stacker-0.1.24` with the same change, `patches/crates/stacker-0.1.24.patch`.
- **cargo for 9front**: the new cargo pins libc 0.2.186 and libssh2-sys 0.3.4; against a
  pinned lock a `[patch]` of another version does not apply (libz-sys: no `off_t`).
  `cargo update --config cargo-plan9.toml -p libc -p libssh2-sys` in `rust/src/tools/cargo`
  (the lock change stays local, as before).
- **Patch series**: `patches/{rust,cargo,backtrace,llvm-project,libc}` (`git format-patch`,
  `BASE`: upstream URL and base), `scripts/rust-patches.sh diff|apply`; checked: applied to the
  base they yield exactly the trees of `plan9`.
- Stage 1 builds without new warnings (the 31 "unexpected cfg plan9" belong to the stage-0 compiler).
  Tests: run.sh amd64, 386, arm64, riscv64 13/13 each; cargo.sh 5/5 and async.sh 5/5 (amd64).
  arm64: `9qemu.u` was older than the newly built kernel (boot-cli refuses): build-boot.sh.
- On the side: the default paths of the scripts to 9front-gcc's `build/` and `out/` (`build-gcc`
  no longer exists, `out-gcc` was outdated); the native gccs for 9front (amd64, 386, arm64,
  riscv64) rebuilt in `out/` against the current trees.
- **Native (2026-11-11)**: LLVM for 9front (amd64, 386, arm64) rebuilt from the rebased
  llvm-project (23.1.5), then rustc 1.102 stage 2 per host. A fresh LLVM build had no
  `bin/llvm-config` (bootstrap: "No such file"), and llvm-native-tools did not have the libraries
  that `llvm-config-plan9.sh` links: `build-llvm.sh` builds them too and makes llvm-config at the end.
  `tests/rustc.sh` amd64, 386, arm64 3/3 each; `tests/cargo-build.sh` amd64, 386, arm64 10/10 each
  (proc macros, serde-derive); cargo for 386, arm64, riscv64 rebuilt, `tests/cargo.sh` 5/5 each.
- **std for 386 and arm64 in the stage-1 sysroot (2026-11-11, for 9front's cargo.sh):** the
  target list in `bootstrap.toml` now also has `i686-unknown-plan9` and `aarch64-unknown-plan9`.
  Pitfall: `./x build library --stage 1 --target A,B` cleans the sysroot
  (`build/host/stage1/lib/rustlib`) down to exactly A and B — the std of `x86_64-unknown-plan9`
  was gone afterwards; always give all targets (or take the list from `bootstrap.toml`).
- **386: stack slots took the whole lower address space (2026-11-11, found with wsys in the
  9pc guest, `/proc/N/segment`):** 64 slots of 64 MB from 1 GiB below the stack occupied on 386
  everything from 0x2100000 to 0x7ff00000 (31 of them, up to the overlap with bss) — including segment(3)'s
  shared region (SHAREDBASE 0x6fe00000: wsys could not map in Wayland pools,
  "segments overlap") and the heap kept 31 MB. Now on 32 bit 16 slots of 8 MB directly
  below SHAREDBASE (USTKTOP/2, from the position of the stack), ~1.5 GB heap; 64 bit unchanged.
  `tests/run.sh` 386 13/13.

- **cargo on the nightly's own crates (2026-11-12):** with the sources from the archive
  (nightly-2026-11-11) cargo's `Cargo.lock` stays as published; our crates follow it instead of
  pinning the lock to ours (the earlier `cargo update -p libc -p libssh2-sys`, a local step lost
  with the fresh archive: "patch was not used", libz-sys without `off_t`). For cargo's plan9
  build only libc (0.2.186) and libssh2-sys (0.3.4) differed: `crates/libc-0.2.186` is our
  libc series (made on 0.2.191, std's version) applied there unchanged, src/plan9.rs identical;
  `crates/libssh2-sys-0.3.4` the 0.3.2 change (0.3.2 dropped, nothing used it). tokio,
  hyper-util and home 0.5.14 of the lock are not built for plan9. cargo still adds the
  dependencies of our curl-sys (rustls) to its lock; no locked version changes.

## Open

As of 2026-10-31: amd64 and 386 cross and native (std, rustc, cargo, proc macros as programs,
file locks), std/core/alloc test suites in the guest green except the TCP tests under load.
- **async**: TCP keepalive in std is missing; a caught note interrupts blocked calls
  (Part 12).
- **arm64** (Part 14): std test suite not run; the guest has only one processor.
- **Tools**: the doc tests of std never run (`--no-doc`); rustdoc and clippy-driver
  each contain the whole compiler (together with rustc ~490 MB; one program for all three
  would be ~170 MB).
- APE's copy procs: after `close` with a running read their buffer stays (leak, cargo).
- acid does not read the ELF symbols of the gcc port (tools/pstack + addr2line instead).
- What Plan 9 does not have (stays so, tests `ignore`d with reason): symlinks, hard links, setting
  atime, reading back TTL/keepalive, linger.
- **segattach/segfree take a usize (2026-11-14, 9space's libc.h):** the length was a ulong,
  32 bits on amd64 too, so a segment of 4 GB or more (an APU's video memory) reached the
  kernel as 0. libc's `segattach`/`segfree` now take `size_t`, std's `proc.rs` passes `SLOT`
  as it is. After the std rebuild cargo kept crates built with the old std ("can't find crate
  for `ash`" in the tree's tests/gpu): scripts that run cargo call the tree's `cargostd`.
- **Thread stacks attached when a thread is made (2026-11-17, the tree's group C):** 9space's
  kernel now makes the procs of one `rfork(RFMEM)` family one memory image: a segment one of
  them attaches or detaches is attached or detached in all (segattach(2)). std attached its 64
  stack slots (16 on 386) up front only because a later segment stayed with the proc that
  attached it. Now `alloc_stack` attaches a slot's segment when a thread is made and
  `free_stack` detaches it (it was `segfree`); the slots are only places (`place_slots`), 1024 of
  them on 64 bit. A place another segment took (one the kernel placed for an attach at 0, the
  heap) stays taken; the thread then gets the next place, or a stack from malloc.

## Several windows a program (2026-11-18)

wsys(4) makes more windows for a program through a window's `clone` file
(`/dev/clone`, `/dev/wsys/n/` for each): windows of their own, dialogs of a
parent (modal or not), popups without a border. The window crates follow:

- `p9win::Window` (win.rs): the process's window (`/dev`) or one made by
  `Window::create(parent, Role)`; `Inputs::start_in`, `Draw::open_in`,
  `cursor::set_in` take its directory; a window made so asks before the
  user's Delete (`askclose`: `Input::CloseRequested`).
- raw-window-handle's `Plan9WindowHandle` has `window`: 0 the process's,
  n wsys' window n.
- winit: windows by `WindowId` (wsys' number); after the first, a window
  is wsys' (a dialog with a parent, a popup without decorations, else a
  window of its own); `platform::plan9::{WindowAttributesExtPlan9::with_modal,
  WindowExtPlan9::wsys_window}`; a dropped window goes at once.
- softbuffer and wgpu-hal draw into the handle's window (`VK_PLAN9_surface`'s
  `pWindowName`: the window's directory; Mesa's plan9 WSI keeps its state
  per window).

The tree's `tests/winit` (multiwin) checks the three kinds with their pixels.
- (2026-11-18) A window of the clone file outlives its wsys as the
  process's window does: p9win keeps how it was made (parent, role, modal,
  askclose, place, label), binds it at `/mnt/wsyswin.k` (k: its key, from 1;
  `/mnt` is mntgen's), and when its reader finds the window's own wsys gone
  (that wsys' process, not `$wsys`, which the process's window may have moved
  on already) it waits for the process's window in the next wsys and makes
  every such window again there, parents first, bound at the same place.
  raw-window-handle's `window` is the key; softbuffer and wgpu-hal take
  `/mnt/wsyswin.k`.
- (2026-11-19) winit's `request_inner_size` and a first window's
  `inner_size`: wctl's `resize -dx -dy` takes the frame, and wsys' frame
  holds its title bar; the size asked was the contents plus 2x the border
  only, so the contents came out a title bar short. Now the frame's extra
  (wctl's rectangle minus the contents, `frame_extra`), 2x the border
  without it (rio).

## The browser's crates (2026-11-20)

The user: "crates werden in toolchain/rust/crates verwaltet, das gilt auch für den
browser", and the rule: the crates that are downloaded from crates.io live here; the
crates Servo brings itself (its own components, its git sources such as stylo) stay in
9space's `browser/`. One exception the user chose: mozjs/mozjs_sys, a crates.io crate in
Servo's lock, stays in `browser/mozjs`, from servo/mozjs' git archive (a whole engine:
SpiderMonkey's configure, the JIT's port; git history for rebases). The crates.io crates the browser (Servo of the nightly 2026-11-19,
servo/servo 9f8bb566) changes for plan9, from the Servo study, here as all others:
dlib 0.5.3, imsz 0.4.1, inventory 0.3.25, ipc-channel 0.23.1, libsqlite3-sys 0.36.0,
mozangle 0.7.1, rustls-platform-verifier 0.7.1, surfman 0.14.0, webdriver 0.54.0,
wr_glyph_rasterizer 0.70.1 (`patches/crates`, `cargo-plan9.toml.in`). libsqlite3-sys and
rustls-platform-verifier stand beside the versions patched before (0.38.1, 0.5.3) under
keys of their own. Also `p9win` in `[patch.crates-io]`, for programs outside this
repository that name it by version (the browser's webfs-rs). Their licences:
`browser/LICENSES.md`. webdriver and wr_glyph_rasterizer are MPL-2.0, so their patches
are too: the first MPL files here (every other crate patched here is permissive), under
the user's exception for the browser (CLAUDE.9space.md, "Licences"). They never go into
the tree: `sys/src/rust/CRATES` names the tree's own, and `scripts/rust/crates.sh`
copies only those.
Checked before the commit: `crates-patch.sh init` and `diff` write all 55 patches byte for
byte; cargo's workspace (build-cargo.sh) and tests/crates resolve offline to the same
packages as before, only the `[[patch.unused]]` list of their lockfiles grows.

## A program's end killed too few procs: malloc's lock held by a dead thread (2026-11-21)

Found in the browser (browser/NOTES.md, 2026-11-21): servoshot hung after its exit, 2 in
90 realweb runs; the procs left were finishing threads (`__rust_plan9_threadstart` ->
`free_thread_data` -> `free`), all asleep in `plock` (malloc's pool lock), main gone.
`end_program` kills the threads on `ALL` one by one (proc(3) ctl kill), under `ALL_LOCK`;
one killed inside malloc dies with the lock held. Not on `ALL`, so not killed: a thread
that had unlinked itself (`free_thread_data` unlinked, then freed its keys, its data, and
in `__rust_plan9_threadstart` its packet), and a new one before `new_thread_data` linked
it (after its `mallocz`). Such a proc then slept on the dead thread's lock for ever.

The fix (patches/rust 0028): `EXITING`, set by `end_program` and `__plan9_abort` under
`ALL_LOCK` before the kills. A proc takes malloc's lock at its start and end only under
`ALL_LOCK` while it is on `ALL`: `new_thread_data` mallocs and links under it;
`end_thread` (was `free_thread_data`; `__rust_plan9_threadstart` and `cproc_child`)
unlinks, frees, hands its packet to `join` (or frees it), unlocks and `_exits`. A proc
that finds `EXITING` ends at once, without malloc (main goes on: the end kills it, or it
is the end). So the end kills it on the list, or finds it gone with only `_exits` left.
No deadlock: nothing takes `ALL_LOCK` while it holds malloc's lock (`slot()` takes it
only on its first use, before; `free_stack` is segdetach or free; `futex_wake_all` has
the bucket locks; `end_program`'s `__ape_exit` runs before it locks).

`tests/exitrace.rs` (tests/run.sh, 500 runs): 4 threads allocating, one starting short
detached threads every 200 µs, main `process::exit` after 1-8 ms; FAIL when procs of it
are left. Before (std of 2026-11-17): "exitrace FAIL 101 procs left"; after: ok, amd64
twice, 386 once; tests/run.sh 14/14. arm64: ok since 2026-11-27 (tests/run.sh 15/15,
with the longer CMDWAIT of the emulated machines).

## eprintln!'s line in one write (2026-11-21)

std's Stderr is unbuffered on every target, and io::Write's own write_fmt writes each
piece of a format by itself (unix too); Stdout is a LineWriter. On 9front the programs
that share a console (wsys, ui, the drivers) cut into each other's lines (once a grep of
tests/gpu). Now, plan9 only: `sys/stdio/plan9.rs` `write_fmt_lines` formats into a
2048-byte buffer on the stack and hands it to its writer in one piece; longer output goes
in order, in pieces from where it spilled. Used by `StderrLock::write_fmt` (io/stdio.rs,
`#[cfg(target_os = "plan9")]`: eprintln! goes through the lock, whose default write_fmt
wrote piece by piece; the RefCell is borrowed only for each write, so a Display that
prints to stderr itself still can) and by the sys Stderr's write_fmt (a panic's message,
panic_output). The first attempt overrode only the sys Stderr: eprintln! never reached it
(the lock's default write_fmt), tests/eprintline still failed alike.
The 2 KB on the stack: a panic within 2 KB of a stack's end faults one frame earlier;
the gap below a thread's stack holds (DEFAULT_MIN_STACK_SIZE 2 MiB).

`tests/eprintline.rs` (tests/run.sh): 4 copies of itself on one stderr pipe, each 2000
lines of 40 pieces; every line read back must be one child's, whole. Before: "eprintline
FAIL 7958 cut lines, 42 of 8000 whole"; after: ok, amd64 twice, 386; 15/15. On the Linux
host (pieces too) it fails alike (7972 cut).

## Present with damage: gfx-rs/wgpu PR #10152 backported (2026-11-21)

ui draws only what changed (Masonry's damage, the tree's ui and masonry_core), but
presented the whole frame: wsys composed the whole window for every change. Upstream
wgpu has the API since PR #10152 ("Add damage-aware presentation via
Queue::present_with_damage", merged into trunk 2026-11-14, commit f061efb29a8b; not in
a release yet): backported to the tree's 28.x crates by hand, under upstream's names
and shape, so that a wgpu with it replaces these patches 1:1. Every ported piece says
"9front: gfx-rs/wgpu PR #10152 (commit f061efb29a8b), backported" in the code (the
patches themselves are regenerated by crates-patch.sh diff: a header would go).

- wgpu-types-28.0.0 (new in patches/crates, and in the tree's sys/src/rust/CRATES):
  `Rect<T> { x, y, w, h }` (top-left origin) with `intersect`, moved from
  wgpu_core::command::Rect.
- wgpu-core-28.0.1: `Surface::present_with_damage` (present = it with `&[]`), the rects
  clipped to the surface's configured size, those outside dropped;
  `Global::surface_present_with_damage` (28 has no core Queue::present: wgpu's
  backend calls the Global). `pub use wgt::Rect` where Rect was.
- wgpu-hal-28.0.1: `Queue::present(surface, texture, damage_rects)` in every backend
  (vulkan, gles egl/wgl/web, metal, dx12, noop, dynamic). Vulkan: VK_KHR_incremental_present
  optional (`private_caps.incremental_present`), VkPresentRegionsKHR chained when the
  slice is not empty (`conv::map_damage_rects`, layer 0). EGL: swap_buffers_with_damage
  (KHR, else EXT; a bottom-left origin).
- wgpu-28.0.0: `Queue::present_with_damage(SurfaceTexture, &[wgpu::Rect<u32>])` as
  upstream's; `SurfaceTexture::present` stays 28's; the detail interface's
  `present_with_damage` defaults to present.

The trunk diff did not apply to 28.x (12 rejects, one hunk placed wrong by patch's fuzz):
ported by hand. Checked: cargo check of the four on the Linux host with vulkan+gles
(nothing new warns); the patches round-trip (the registry's crate + patch = crates/).
No crate calls hal's Queue::present itself; Servo (30.x) lists the 28.x crates only as
[[patch.unused]].

ui (tree, ../cmd/ui/src/gpu.rs) presents the part it drew as the damage. Every image it
presents holds the whole picture (ui blits all of its kept texture into whichever
swapchain image it got), so the damage since the last present is the part drawn now;
blitting only the part would need the union since that image was presented. The
tree's tests/gpu uidamage.rc (only ui's progress bar changing, WSYSDEBUG=damage):
192864 pixels of windows a frame before (the whole 500x400 window), 10516 after.
That needed masonry_core too (the tree's xilem/): its layout pass repainted every
widget laid out again (upstream's TODO), the root included, so the damage was the
window; now only what asked for layout or changed size (sys/src/rust/README.md).
tests/gpu 203/203, tests/uiserver all passed, tests/ui 233/233.

## clang's patches in the llvm-project series (2026-11-26)

toolchain/clang (9space's `CLANG_DIR`) builds clang, lld and LLVM's runtimes
for 9front from this llvm-project: patches 0002-0004 (`Triple::Plan9`, clang's
target and driver with `-fplan9-extensions`, compiler-rt and libc++ on APE);
its NOTES.md is the log. For rustc: `x86_64-unknown-plan9` & co. now parse as
OS `plan9`, not unknown. Expected without effect: rustc sets emulated TLS
itself (`Options.EmulatedTLS`), the X86 and AArch64 backends key nothing on
an unknown OS, 386's stack alignment stays 4 (16 only for Linux, Darwin,
kFreeBSD, 64 bit), and the cross rustc on Linux uses Rust's CI LLVM.
Confirmed (2026-11-27): Rust's LLVM rebuilt from the series
(`scripts/build-llvm.sh`) for amd64, 386 and arm64, the native rustc, rustdoc,
rustfmt, clippy and cargo built and installed against it (build-toolchains'
steps rustc-A .. install-A); tests/run.sh 15/15 and rustc.sh 3/3 in the guest on
each of the three. arm64's run is the first with exitrace and eprintline there
(both ok; run.sh now gives the emulated machines `CMDWAIT=900`: exitrace's 500
runs took longer than boot-cli's 60 s a line).

0013: `#pragma varargck` as kencc checks it (clang's Parse and Sema,
`SemaPlan9`; toolchain/clang NOTES.md part 9). Without effect for rustc:
clang's front end only.

0005 (getMainExecutable by rc's `$path`) and 0006 (libc++abi's
`__cxa_thread_atexit`) are the native clang's. 0007: on Plan 9,
`sys::getDefaultTargetTriple` follows `$objtype` (amd64, 386, arm64; another
name as `<objtype>-unknown-plan9`), so a 9front clang makes the programs of
the machine mk is building for. Without effect for rustc: it gives LLVM the
target triple itself.

## The plan9 targets neutral between gcc and clang (2026-11-26)

On the user's decision the Plan 9 targets no longer name gcc's runtime
(patch rust 0030): `no_default_libraries` is off, so the C driver links
what it links for any of its programs -- its start files, `--wrap=main`,
its runtime (gcc: libgcc with its unwinder; clang: compiler-rt and
libunwind, llvm-project 0008) and APE; rustc adds only `-lp9 -lbsd -lap`
in a group and the entry `__p9__main`. The default linker is the C++
driver (`x86_64-pc-plan9-g++` & co.): a program that links C++ (Mesa's, in
libvulkan.a) gets its library from it (libstdc++, libc++), and the crates
no longer link `stdc++` themselves (wgpu-hal 28's patch; the tree's wsys,
cargo.sh with `$XCXX`). Built: stage 1, stage 2, cargo, out/ for amd64,
386, arm64. tests/run.sh amd64 15/15 (unwind, cxxmain); the tree's Rust
programs with gcc and with clang (tree-clang): gpu 203/203 each.

- 2026-11-27, 9space stage 3 review: std (patch 0031): try_clone opens #d/n with OCEXEC (dup gave descriptors every later child kept), listen/accept open close-on-exec at once and pipe(2) holds NOCEXEC against spawn's rfork, error_kind ignores the file name after ": '", thread::sleep sleeps the rest after a note, "Killed" is a note (code None), a pump's reader/writer error stays. winit: the c message of a key whose k pressed it is not a second press (Enter, Backspace, arrows acted twice), Ctrl+letter's logical key is the letter. p9win: its readers read again after an interrupted read (a caught note ended them).

## url 2.5.9 beside 2.5.8 (2026-12-01)

The browser's nightly of 2026-11-29 takes url 2.5.9 (patches/crates/url-2.5.9.patch, the
same file-path change as 2.5.8's). 2.5.9 follows the URL Standard for a `blob:` URL's
origin (only an inner http, https or file URL gives it) and percent-encodes queries and
paths more strictly: a fix for browsers' same-origin checks. The 2.5.8 patch stays for
cargo: its `Cargo.lock` stays as the nightly publishes it (2026-11-12 above), and even
the nightly of 2026-12-01 (cargo 39eba940b) and cargo's master still lock url 2.5.8.
Cargo uses no `blob:` origins (registry and git URLs only). Without a patch for its
locked version cargo would take url unpatched from the registry, and a lock with
2.5.8 must not lose the patch either. tests/crates' httptest and tlsdns (their locks are
not in git) moved to 2.5.9 with `cargo update -p form_urlencoded --precise 1.2.3` and
`-p url@2.5.8 --precise 2.5.9`. The 2.5.8 patch goes when cargo's lock moves.

## sqlite: a VFS of its own, with WAL (2026-12-09)

libsqlite3-sys (0.41.0, the browser's since 2026-12-29 (0.36.0 before), and 0.38.1, cargo's; the same `sqlite3/plan9.c` in
both patches) had "unix-dotfile" as the default VFS and SQLITE_OMIT_WAL: every transaction
made, wrote and removed a journal file and a lock directory. Servo asks for WAL; on Plan 9
it fell back to that journal, and a page's localStorage.setItem cost about 170 ms each on
the test guest's root (mdn: 86 of them, 10 s; browser/NOTES.md 2026-12-09).

`plan9.c` is now the default VFS "plan9": the unix VFS without locks ("unix-none") for
the I/O; the file locks (sqlite's SHARED/RESERVED/PENDING/EXCLUSIVE, os_unix.c's rules)
and the WAL index (the -shm file's 8 lock slots and regions) in a segment of segment(3)
per database (APE's shm_open, named sqlite.<FNV-1a of the path>, 64 MB of addresses on
64-bit machines, 4 MB on 386): a lock word, a table of owners (one per connection: pid,
lock level, WAL index locks) and the index. An owner whose process is gone (#p/PID) is
removed when it is in the way, as the kernel drops a dead process's record locks on
Unix; each lock operation records the current proc's pid (each thread is a proc, a
connection may outlive the one that opened it). The first connection to map the WAL index
starts it empty (as the unix VFS truncates -shm); the last close removes the segment.
build.rs drops SQLITE_OMIT_WAL (SQLITE_MAX_MMAP_SIZE=0 stays: APE's mmap of a file is a
copy). On the guest: 200 commits of one connection take 8.2 s in WAL against 33.8 s with
the journal.

`tests/sqlite.sh` (tests/crates/sqlitewal): WAL and journal databases with 4 writer
processes and a reader, 4 writer threads, a writer that dies in its transaction (its rows
gone, integrity_check ok, the next writer goes on after 0.1 s), no segment left; then a
stress mode. It found a kernel bug: with mount -C (lib/namespace's root) a reader kept a
stale copy of a file another process wrote (the tree's port/cache.c, patch-upstream 0125);
the test needs a kernel with that fix.

## Cranelift's JIT on plan9 (2026-12-10)

For Newspeak's VM (a Rust VM with a Cranelift JIT, ported to 9space): cranelift-jit 0.138.1,
region 3.0.2 and target-lexicon 0.13.6 in `patches/crates`, `segflush` in the libc series
(0009). (First made for cranelift-jit 0.134.3 and target-lexicon 0.13.5; carried to the
VM's Cranelift 0.138 the same day, the patches applied with offsets only.)

- target-lexicon: `OperatingSystem::Plan9` ("plan9"); its calling convention is System V
  (gcc's and clang's for the plan9 targets). Without it the build script of target-lexicon
  panics on the target name, and Cranelift (cranelift-native's host triple) cannot build.
- region: `src/os/plan9.rs`. An allocation is a segment of its own (segattach "memory"),
  free detaches it; protect is 9space's segprot(2) (rights of single pages: none, read,
  write, execute; write and execute at once refused, W^X); lock/unlock do nothing;
  query reads /proc/<pid>/segment (sorted by address; a segment's rights, not its pages').
- cranelift-jit: `src/plan9.rs`. Its default memory (SystemMemoryProvider, memmap2's
  anonymous maps, which Plan 9 lacks) takes page runs of process-wide arenas: 64 MB
  segments, readable and writable; a finalized module's code is made readable and
  executable (region's protect: segprot, the kernel flushes the instruction cache), the
  read-only data read only; a freed run goes back (segfree, its pages to the system, and
  segprot SEGPDEFAULT: writable again). The
  libcalls of `default_libcall_names` (ceil, floor, trunc, nearbyint, fma, memcpy, memmove,
  memset, memcmp) come from a table of wrappers in place of dlsym.

The first JIT run hung in the kernel: segflush of a fresh segment never returned (the proc
unkillable, spinning). 9front's typo in segflush1's page rounding (`from &= ~(BY2PG)`,
fixed upstream 2026-12-09, 4caf6c1b3, merged to main the same day) sent the page loop
below the segment whenever the start had bit 12 set (Newspeak's arena at 0x7ffffafff000).
A kernel from before the merge hangs a JIT; the instance had one until its update.

`scripts/crates-patch.sh diff` leaves out cargo's `.cargo-ok` (its content differs between
the registry's unpackings: it put a hunk into seven unrelated patches).

Verified in the instance (~/9space, kernel with the fix), Newspeak's VM with the JIT
(newspeak_new, plan9/: a package of its own with its own Cargo.lock, cargo --config
cargo-plan9.toml): AWFY Richards 0.64 s (interpreter 1.75 s), NBody 0.74 s (3.15 s),
DeltaBlue 110 ms (118 ms); the hosted compiler's snapshot byte-identical to Linux's; its
integration tests 8/8, the JIT's among them.

### W^X (2026-12-10)

First the JIT's memory was writable and executable at once (segflush(2): 9front has rights
per segment only). 9space's kernel now has rights of single pages, segprot(2) (tree
MEMORY.md, segflush(2)), in the libc series (0010: `segprot`, `SEGP*`); region's protect and
cranelift-jit's memory use it: code is written, then made readable and executable, never
both. A Newspeak VM built after this links `__p9_segprot` and no segflush.

## 2026-12-11: riscv64's stage-1 std again; tests/guest.sh fails a guest that did not boot
SpiderMonkey alone (browser/tests/jsrun) wanted riscv64gc-unknown-plan9's std, which the
last build-toolchains left out. Trap: `./x build --stage 1 library --target
riscv64gc-unknown-plan9` alone makes the stage-1 sysroot hold that target and the host's
only (amd64's, 386's, arm64's std gone from `build/host/stage1/lib/rustlib`); with every
target at once, as build-toolchains' rust-stage1 step, they are back in seconds (their builds
stay in stage1-std, the files keep their times, so cargostd keeps the cargo caches).
tests/guest.sh printed nothing and passed when the guest never booted (arm64 with MEM=4096:
boot-cli.sh's virt has highmem=off, QEMU refuses): its log is shown only from
`init: starting`. Now a log without that line is printed whole and the script fails.

## rust-analyzer (2026-12-11)

rust-analyzer on 9space, for acme through acme-lsp (dist/wiki/Developing.md), amd64.
- **The server**: `scripts/build-rust-analyzer.sh` builds it as `scripts/build-cargo.sh`
  builds cargo: the standalone build (crates.io's `ra_ap_*` in place of the compiler's
  crates), as rust-analyzer's own releases; `tests/out/ra-port/T/release/rust-analyzer`,
  55 MB. stdx's `read2` had no plan9 arm (unix: poll and O_NONBLOCK, which Plan 9's pipes
  lack): the same as cargo-util's on plan9, a thread per pipe.
- **inventory**: salsa registers its parts through inventory; the archive's lock (and its
  vendor/) has 0.3.24, which our patch (crates/inventory-0.3.25, `.init_array` on plan9) does
  not reach ("patch ... was not used in the crate graph"), and rust-analyzer panicked at once:
  "ingredient `salsa::input::JarImpl<base_db::AllCrates>` was not registered". The script
  takes 0.3.25 into the build's lock (`cargo update --precise`, dist/expected-changes); the
  lock in git stays the archive's, beside its vendor/. Check after a nightly update: cargo's
  "was not used" warnings name a patched crate whose locked version the patch misses.
- **Proc macros**: `rust-analyzer-proc-macro-srv` needs the compiler's crates (rustc_metadata
  loads the macros); bootstrap builds it: `./x build --stage 2 --host T --target T
  rust-analyzer-proc-macro-srv`, static as rustfmt (Part 13: the crates' `extern crate
  rustc_driver` left out on plan9). It loads a proc macro with
  `rustc_metadata::locator::get_proc_macros`, which on plan9 starts the macro's program
  (`remote::load`, Part 7): no code of its own for Plan 9 beyond `dylib.rs`'s copy helper
  (unix's: the program runs where it is). rust-analyzer finds it in the sysroot,
  `libexec/rust-analyzer-proc-macro-srv` (install.sh). 10 MB stripped.
- **std's sources**: `./x dist rust-src` (`build/dist/rust-src-*.tar.gz`) failed vendoring:
  library/Cargo.toml patches libc to `../../libc`, ours; the component now carries it as
  `lib/rustlib/src/libc`, where that path points from `lib/rustlib/src/rust/library`
  (bootstrap's dist.rs). install.sh puts the sources into the tree and
  `rust-src-T.tgz` (9.7 MB); rust-analyzer and the proc-macro server go into
  `rust-tools-T.tgz`.
- **Tried on the X1** (9space, a cargo project with a derive macro of its own):
  `rust-analyzer analysis-stats .` 12 s (std, core, alloc: 1.37 million lines, every type
  inferred); over LSP hover, definition, a hover into std (HashMap::get), the derive's
  method (`Point::hello`, its type), diagnostics, flycheck (`cargo check`).
  `tests/tools.sh` 26/26: the archives unpacked in the guest, `rust-analyzer analysis-stats`
  on a crate whose type comes from its own derive (`ra-typed`: no expression without a type).
- **build-toolchains**: steps `rust-src` and `ra-amd64`, the proc-macro server in `rustc-amd64`;
  386 and arm64 not tried.
- **Trap**: the stage-2 build for one host removes the other targets' std from the stage-1
  sysroot (`build/host/stage1/lib/rustlib`: 386, arm64, riscv64 gone); `./x build --stage 1
  library --target` with every target brings them back (2026-12-11 entry above).

## rustc on riscv64 (2026-12-23)

Native Rust for riscv64gc-unknown-plan9, as arm64's (Part 14): LLVM with the RISCV backend
(`objtype=riscv64 scripts/build-llvm.sh`, build/llvm-plan9.riscv64; clang's native build had
shown that LLVM runs there), rustc, rustdoc, rustfmt, clippy, cargo, `scripts/install.sh`'s
archives. Two things were riscv64's own:
- **cc** (rustc's Cargo.toml: `crates/cc-1.4.3`, the copy cargo has since Part 15): without
  it the C and C++ of the compiler's crates (rustc_llvm's wrapper, psm, blake3) would be built
  `-mabi=lp64`, soft float, and not link with lp64d.
- **libatomic**: rustc_llvm's build.rs links it on every riscv but FreeBSD and OpenBSD, for
  gccs that call it for sub-word atomics. 9space's gcc has them inline and no libatomic; nothing
  in LLVM's archives or the wrapper names `__atomic_*`: plan9 is excepted too.
- **Results** (QEMU virt, TCG, 4 processors, `PLAN9` = the tree's `main`): rustc.sh 3/3, run.sh
  15/15, cargo.sh 5/5, cargo-build.sh 10/10 (21 min), tools.sh 21/21; run.sh amd64 15/15 with the
  stage-1 compiler rebuilt. rust-analyzer not tried (as on 386 and arm64), nor the VisionFive 2.
- The guest had ext4srv with a fix not yet in the tree's `main` (a directory that changes while
  it is read lost entries): with the old one a build on an ext4 disk can miss files ("can't
  find crate").

## winit: a key and its character (2026-12-26)

kbdfs(8) sends a key as k and its character as c, from another thread. winit waited
30 ms for the c; one that came later, or after the key's K, was a second press (Tab went
two widgets on, ^V pasted twice), seen under load only. `p9win::input::Order` puts them
in order: what comes after a key that types waits for its character (at most 100 ms), and
the late character of a key pressed already is dropped once. It uses only std, its tests
run on the host: `rustc --edition 2021 --test plan9/p9win/tests/order.rs` (the tree's
`tests/static` does). p9win's `keys` and `Input` are files of their own for that. The
repeats of a held Backspace, arrow, Enter or Tab, dropped until now against that same
second press, reach the program (`repeat: true`; the tree's `tests/winit` holds keys).
