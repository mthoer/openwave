use std::{env, fs, path::PathBuf};

fn main() {
    catalogs();
    let path = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("manifest directory"))
        .join("../../VERSION");
    println!("cargo:rerun-if-changed={}", path.display());
    let text = fs::read_to_string(&path).expect("read release VERSION");
    let version = text.strip_suffix('\n').unwrap_or(&text);
    let parts: Vec<_> = version.split('.').collect();
    assert!(
        parts.len() == 3
            && parts.iter().all(|part| {
                !part.is_empty()
                    && part.bytes().all(|b| b.is_ascii_digit())
                    && (part.len() == 1 || !part.starts_with('0'))
                    && part.parse::<u64>().is_ok()
            }),
        "VERSION must be canonical MAJOR.MINOR.PATCH"
    );
    assert_eq!(
        version,
        env::var("CARGO_PKG_VERSION").expect("package version"),
        "workspace package version must match VERSION"
    );
    println!("cargo:rustc-env=OPENWAVE_VERSION={version}");
    println!("cargo:rerun-if-env-changed=RUSTC");
    let compiler = std::process::Command::new(env::var_os("RUSTC").expect("Cargo compiler"))
        .arg("--version")
        .output()
        .expect("identify build compiler");
    assert!(
        compiler.status.success(),
        "build compiler version query failed"
    );
    let compiler = String::from_utf8(compiler.stdout).expect("compiler version is UTF-8");
    let compiler = compiler
        .lines()
        .next()
        .expect("compiler version is nonempty");
    println!("cargo:rustc-env=OPENWAVE_BUILD_RUSTC={compiler}");
    println!(
        "cargo:rustc-env=OPENWAVE_BUILD_TARGET={}",
        env::var("TARGET").expect("Cargo target")
    );
}

fn unquote(line: &str) -> Option<String> {
    let body = line.trim().strip_prefix('"')?.strip_suffix('"')?;
    let mut text = String::new();
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            text.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => text.push('\n'),
            Some('t') => text.push('\t'),
            Some(other) => text.push(other),
            None => panic!("dangling escape in {line}"),
        }
    }
    Some(text)
}

/// (msgid, msgstr) pairs with a translation, skipping the header and fuzzy entries.
fn parse(text: &str) -> Vec<(String, String)> {
    let mut entries = Vec::new();
    let (mut id, mut translation, mut fuzzy) = (None::<String>, None::<String>, false);
    let mut field: Option<&str> = None;
    let mut flush =
        |id: &mut Option<String>, translation: &mut Option<String>, fuzzy: &mut bool| {
            if let (Some(id), Some(translation)) = (id.take(), translation.take())
                && !id.is_empty()
                && !translation.is_empty()
                && !*fuzzy
            {
                entries.push((id, translation));
            }
            *fuzzy = false;
        };
    for line in text.lines().chain(std::iter::once("")) {
        let line = line.trim();
        if line.is_empty() {
            flush(&mut id, &mut translation, &mut fuzzy);
            field = None;
        } else if line.starts_with("#,") {
            fuzzy |= line.contains("fuzzy");
        } else if line.starts_with('#') {
            continue;
        } else if let Some(rest) = line.strip_prefix("msgid ") {
            flush(&mut id, &mut translation, &mut fuzzy);
            id = unquote(rest);
            field = Some("msgid");
        } else if let Some(rest) = line.strip_prefix("msgstr ") {
            translation = unquote(rest);
            field = Some("msgstr");
        } else if let Some(more) = unquote(line) {
            match field {
                Some("msgid") => id.get_or_insert_with(String::new).push_str(&more),
                Some("msgstr") => translation.get_or_insert_with(String::new).push_str(&more),
                _ => panic!("continuation without a field: {line}"),
            }
        } else {
            panic!("unsupported po line: {line}");
        }
    }
    entries.sort();
    entries.dedup_by(|a, b| a.0 == b.0);
    entries
}

/// Compiles po/<language>.po into lookup tables, so translations ship inside
/// the binary rather than as .mo files the installer would have to own.
fn catalogs() {
    let po = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../../po");
    println!("cargo:rerun-if-changed={}", po.display());
    let mut languages: Vec<_> = fs::read_dir(&po)
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
                .filter_map(|name| name.strip_suffix(".po").map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    languages.sort();
    let mut code = String::from("static CATALOGS: &[Catalog] = &[\n");
    for language in languages {
        let path = po.join(format!("{language}.po"));
        println!("cargo:rerun-if-changed={}", path.display());
        let text = fs::read_to_string(&path).unwrap();
        code.push_str(&format!(
            "    Catalog {{ language: {language:?}, messages: &[\n"
        ));
        for (id, translation) in parse(&text) {
            code.push_str(&format!("        ({id:?}, {translation:?}),\n"));
        }
        code.push_str("    ] },\n");
    }
    code.push_str("];\n");
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("catalogs.rs");
    fs::write(out, code).unwrap();
}
