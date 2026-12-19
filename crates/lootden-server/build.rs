//! Embeds migrations/NNNN.sql, in order, as `MIGRATIONS`. Adding a migration is
//! dropping in the next numbered file; shipped files are never edited.

use std::{env, fs, path::Path};

fn main() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut files: Vec<_> = fs::read_dir(&dir)
        .expect("migrations folder")
        .map(|e| e.expect("migration entry").path())
        .filter(|p| p.extension().is_some_and(|x| x == "sql"))
        .collect();
    files.sort();
    for (i, f) in files.iter().enumerate() {
        let want = format!("{:04}.sql", i + 1);
        assert_eq!(
            f.file_name().unwrap().to_string_lossy(),
            want,
            "migrations must be numbered 0001.sql, 0002.sql... with no gaps"
        );
        println!("cargo:rerun-if-changed={}", f.display());
    }
    let mut out = String::from(
        "/// Ordered schema migrations, mirrored from the TypeScript server.\npub static MIGRATIONS: &[&str] = &[\n",
    );
    for f in &files {
        out.push_str(&format!("    include_str!({:?}),\n", f.display().to_string()));
    }
    out.push_str("];\n");
    fs::write(Path::new(&env::var("OUT_DIR").unwrap()).join("migrations.rs"), out).unwrap();
}
