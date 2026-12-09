// SPDX-License-Identifier: MIT
// sqlite on 9front with libsqlite3-sys's plan9.c VFS (locks and the WAL index in a
// segment of segment(3)): WAL mode, writers in several processes and threads at once,
// readers beside them, a rollback-journal database likewise, a process that dies in the
// middle of a write transaction (its locks must go with it, its rows must not count),
// and the segments gone after the last close. Prints "ok ..." lines; exits non-zero on
// the first failure.
use rusqlite::{Connection, OpenFlags};
use std::process::Command;
use std::time::{Duration, Instant};

const WRITERS: usize = 4;
const ROWS: usize = 100;

fn open(path: &str) -> Connection {
    let c = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
    )
    .unwrap_or_else(|e| fail(&format!("open {path}: {e}")));
    c.busy_timeout(Duration::from_secs(300)).unwrap();
    c
}

fn fail(msg: &str) -> ! {
    eprintln!("sqlitewal: FAIL {msg}");
    std::process::exit(1);
}

fn count(c: &Connection) -> i64 {
    c.query_row("SELECT count(*) FROM t", [], |r| r.get(0))
        .unwrap_or_else(|e| fail(&format!("count: {e}")))
}

fn insert(c: &Connection, who: &str, n: usize) {
    for i in 0..n {
        c.execute("INSERT INTO t (who, i) VALUES (?1, ?2)", (who, i as i64))
            .unwrap_or_else(|e| fail(&format!("{who} insert {i}: {e}")));
    }
}

fn mkdb(path: &str, mode: &str) {
    let _ = std::fs::remove_file(path);
    let c = open(path);
    let m: String = c
        .query_row(&format!("PRAGMA journal_mode={mode}"), [], |r| r.get(0))
        .unwrap_or_else(|e| fail(&format!("journal_mode {mode}: {e}")));
    if m != mode {
        fail(&format!("journal_mode {mode}: got {m}"));
    }
    c.execute("CREATE TABLE t (who TEXT, i INTEGER)", []).unwrap();
}

fn segments() -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir("#g")
        .map(|d| {
            d.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.starts_with("ape.shm.sqlite."))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

// writers in processes (self, "writer PATH NAME") and a reader beside them
fn processes(me: &str, path: &str) {
    let kids: Vec<_> = (0..WRITERS)
        .map(|k| {
            Command::new(me)
                .args(["writer", path, &format!("p{k}")])
                .spawn()
                .unwrap_or_else(|e| fail(&format!("spawn: {e}")))
        })
        .collect();
    let r = open(path);
    let mut last = 0;
    let t0 = Instant::now();
    while last < (WRITERS * ROWS) as i64 && t0.elapsed() < Duration::from_secs(600) {
        let n = count(&r);
        if n < last {
            fail(&format!("{path}: the count went back, {last} then {n}"));
        }
        last = n;
        std::thread::sleep(Duration::from_millis(5));
    }
    for mut k in kids {
        let s = k.wait().unwrap();
        if !s.success() {
            fail(&format!("{path}: a writer: {s}"));
        }
    }
    let n = count(&r);
    if n != (WRITERS * ROWS) as i64 {
        fail(&format!("{path}: {n} rows, not {}", WRITERS * ROWS));
    }
}

fn threads(path: &str) {
    let hs: Vec<_> = (0..WRITERS)
        .map(|k| {
            let p = path.to_string();
            std::thread::spawn(move || insert(&open(&p), &format!("t{k}"), ROWS))
        })
        .collect();
    for h in hs {
        h.join().unwrap_or_else(|_| fail("a thread panicked"));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("writer") => {
            insert(&open(&args[2]), &args[3], ROWS);
            return;
        }
        Some("die") => {
            // a write transaction, in the WAL and holding its locks, then gone
            let c = open(&args[2]);
            c.execute_batch("BEGIN IMMEDIATE").unwrap();
            insert(&c, "dead", 10);
            std::process::abort();
        }
        Some("stress") => {
            // the processes test of one mode, N times (to catch a rare race)
            let dir = format!("/tmp/sqlitewal.{}", std::process::id());
            std::fs::create_dir_all(&dir).unwrap();
            let n: usize = args[3].parse().unwrap();
            for i in 0..n {
                let path = format!("{dir}/stress.db");
                mkdb(&path, &args[2]);
                let t0 = Instant::now();
                processes(&args[0], &path);
                println!("ok stress {} {i}: {:?}", args[2], t0.elapsed());
            }
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        _ => {}
    }
    let me = &args[0];
    let dir = format!("/tmp/sqlitewal.{}", std::process::id());
    std::fs::create_dir_all(&dir).unwrap();
    let before = segments();
    // one connection, a commit per row, as Servo's web storage does: the cost of one
    for mode in ["wal", "delete"] {
        let path = format!("{dir}/timing-{mode}.db");
        mkdb(&path, mode);
        let c = open(&path);
        let t0 = Instant::now();
        insert(&c, "timing", 200);
        println!("ok {mode}: 200 commits of one connection: {:?}", t0.elapsed());
    }

    for mode in ["wal", "delete"] {
        let path = format!("{dir}/{mode}.db");
        mkdb(&path, mode);
        let t0 = Instant::now();
        processes(me, &path);
        println!("ok {mode}: {WRITERS} writer processes, a reader: {:?}", t0.elapsed());
        let t0 = Instant::now();
        threads(&path);
        let n = count(&open(&path));
        if n != (2 * WRITERS * ROWS) as i64 {
            fail(&format!("{path}: {n} rows after the threads"));
        }
        println!("ok {mode}: {WRITERS} writer threads: {:?}", t0.elapsed());

        let s = Command::new(me).args(["die", &path]).status().unwrap();
        if s.success() {
            fail("the dying writer exited");
        }
        let t0 = Instant::now();
        let c = open(&path);
        insert(&c, "after", 1);
        let n = count(&c);
        if n != (2 * WRITERS * ROWS + 1) as i64 {
            fail(&format!("{path}: {n} rows after the dead writer"));
        }
        let dead: i64 = c
            .query_row("SELECT count(*) FROM t WHERE who = 'dead'", [], |r| r.get(0))
            .unwrap();
        if dead != 0 {
            fail(&format!("{path}: {dead} rows of the dead writer"));
        }
        let ic: String = c.query_row("PRAGMA integrity_check", [], |r| r.get(0)).unwrap();
        if ic != "ok" {
            fail(&format!("{path}: integrity_check: {ic}"));
        }
        drop(c);
        println!("ok {mode}: a writer died in its transaction, the next wrote after {:?}", t0.elapsed());
    }
    let after = segments();
    if after != before {
        fail(&format!("segments left: {:?}, before {:?}", after, before));
    }
    let _ = std::fs::remove_dir_all(&dir);
    println!("ok segments: none left");
}
