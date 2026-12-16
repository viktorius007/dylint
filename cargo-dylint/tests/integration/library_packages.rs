use assert_cmd::{
    assert::OutputAssertExt,
    cargo::{cargo_bin, cargo_bin_cmd},
};
use dylint_internal::{
    CommandExt, cargo, env, library_path_with_toolchain, library_plain_filename,
    packaging::isolate,
    rustup::{active_toolchain, parse_toolchain},
    testing::{copy_dir, new_template},
};
use predicates::prelude::*;
use std::{
    fs::{OpenOptions, create_dir_all, read, read_to_string, write},
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use tempfile::{tempdir, tempdir_in};

// smoelius: "Separate lints into categories" commit
const REV: &str = "402fc24351c60a3c474e786fd76aa66aa8638d55";

#[test]
fn metadata_respects_lockfile_flags() {
    let root = tempdir().unwrap();
    let manifest = root.path().join("Cargo.toml");
    let package = "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
    for (path, contents) in [
        (root.path().to_owned(), package),
        (
            root.path().join("dep"),
            "[package]\nname = \"dep\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        ),
    ] {
        create_dir_all(path.join("src")).unwrap();
        write(path.join("src/lib.rs"), "").unwrap();
        write(path.join("Cargo.toml"), contents).unwrap();
    }
    std::process::Command::new(env!("CARGO"))
        .current_dir(root.path())
        .args(["generate-lockfile", "--offline"])
        .success()
        .unwrap();
    let lock = root.path().join("Cargo.lock");
    let original = read(&lock).unwrap();
    write(
        &manifest,
        format!("{package}[dependencies]\ndep = {{ path = \"dep\" }}\n"),
    )
    .unwrap();

    for flag in ["--locked", "--frozen"] {
        cargo_bin_cmd!("cargo-dylint")
            .current_dir(root.path())
            .args(["dylint", "--all", "--", flag])
            .assert()
            .failure()
            .stderr(predicate::str::contains(format!(
                "because {flag} was passed"
            )));
        assert_eq!(original, read(&lock).unwrap());
    }

    cargo_bin_cmd!("cargo-dylint")
        .current_dir(root.path())
        .args(["dylint", "--all"])
        .assert()
        .success();
    assert_ne!(original, read(&lock).unwrap());
}

#[test]
fn target_dir() {
    target_dir_inner(false);
}

#[test]
fn target_dir_with_explicit_target() {
    target_dir_inner(true);
}

fn target_dir_inner(explicit_target: bool) {
    let root = tempdir().unwrap();
    let path = root.path();
    let library = dunce::canonicalize("../examples/general/crate_wide_allow").unwrap();
    let target = explicit_target.then(|| {
        let toolchain = active_toolchain(&library).unwrap();
        let (_, target) = parse_toolchain(&toolchain).unwrap();
        target
    });
    create_dir_all(path.join("src")).unwrap();
    write(path.join("src/lib.rs"), "").unwrap();
    write(
        path.join("Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();

    let command = || {
        let mut command = cargo_bin_cmd!("cargo-dylint");
        command
            .current_dir(path)
            .env(env::CARGO_TARGET_DIR, path.join("environment-target"))
            .env_remove(env::DYLINT_LIBRARIES_DIR)
            .args(["dylint", "--path"])
            .arg(&library)
            .args(["--target-dir", "cli-target"]);
        if let Some(target) = &target {
            command.env("CARGO_BUILD_TARGET", target);
        }
        command
    };
    command().assert().success();
    assert!(path.join("cli-target/dylint/libraries").is_dir());
    assert!(path.join("cli-target/dylint/target").is_dir());
    assert!(!path.join("environment-target").exists());

    command()
        .args(["--no-build", "--", "--target-dir=check-target"])
        .assert()
        .success();
    let check_target = path.join("check-target");
    let check_target =
        target.map_or_else(|| check_target.clone(), |target| check_target.join(target));
    assert!(check_target.join("debug").is_dir());
}

#[test]
fn array_pattern() {
    let assert = cargo_bin_cmd!("cargo-dylint")
        .current_dir("../fixtures/array_pattern")
        .args(["dylint", "list"])
        .assert()
        .success();
    let stdout = std::str::from_utf8(&assert.get_output().stdout).unwrap();
    let lines = stdout.lines().collect::<Vec<_>>();
    assert_eq!(2, lines.len());
    assert!(lines[0].starts_with("clippy "));
    assert!(lines[1].starts_with("question_mark_in_expression "));
}

#[cfg(unix)]
#[test]
fn edition_2021() {
    use assert_cmd::assert::OutputAssertExt;
    use dylint_internal::rustup::SanitizeEnvironment;
    use std::{fs::create_dir, os::unix::fs::symlink, path::Path};

    let cargo_home = tempdir().unwrap();
    let cargo_home_bin = cargo_home.path().join("bin");
    create_dir(&cargo_home_bin).unwrap();
    let cargo_dylint = env!("CARGO_BIN_EXE_cargo-dylint");
    symlink(cargo_dylint, cargo_home_bin.join("cargo-dylint")).unwrap();

    // smoelius: Sanity. Because this test is likely to have been run by `cargo test`, the
    // environment variables `CARGO`, etc. will have already been set. Thus, we must call
    // `sanitize_environment` to clear them.
    std::process::Command::new("rustup")
        .sanitize_environment()
        .current_dir("../fixtures/edition_2021")
        .args(["which", "cargo"])
        .assert()
        .success()
        .stdout(predicate::str::contains("1.84"));

    let path = Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../examples/general/crate_wide_allow"
    ));

    // smoelius: The next command must be `cargo` so that we invoke the `rustup` proxy. The command
    // cannot be `cargo-dylint`.
    std::process::Command::new("cargo")
        .sanitize_environment()
        .current_dir("../fixtures/edition_2021")
        .env("CARGO_HOME", cargo_home.path())
        .args(["dylint", "--path", &path.to_string_lossy()])
        .assert()
        .success()
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("2024").not());
}

#[test]
fn invalid_pattern() {
    for pattern in ["/*", "../*"] {
        let tempdir = tempdir().unwrap();

        cargo::init("package `invalid_pattern_test`")
            .build()
            .current_dir(&tempdir)
            .args(["--name", "invalid_pattern_test"])
            .success()
            .unwrap();

        let mut file = OpenOptions::new()
            .append(true)
            .open(tempdir.path().join("Cargo.toml"))
            .unwrap();

        // smoelius: For the `../*` test to be effective, there must be multiple copies of Dylint in
        // Cargo's `checkouts` directory.
        write!(
            file,
            r#"
[workspace.metadata.dylint]
libraries = [
    {{ git = "https://github.com/trailofbits/dylint", pattern = "examples/general/crate_wide_allow", rev = "{REV}" }},
    {{ git = "https://github.com/trailofbits/dylint", pattern = "{pattern}" }},
]
"#,
        )
        .unwrap();

        cargo_bin_cmd!("cargo-dylint")
            .current_dir(&tempdir)
            .args(["dylint", "--all"])
            .assert()
            .failure()
            .stderr(
                predicate::str::is_match(r#"Could not canonicalize "[^"]*""#)
                    .unwrap()
                    .or(predicate::str::is_match(
                        r"Pattern `[^`]*` could refer to `[^`]*`, which is outside of `[^`]*`",
                    )
                    .unwrap()),
            );
    }
}

#[test]
fn library_packages_in_dylint_toml() {
    let temp_fixture = tempdir_in("../fixtures").unwrap();
    copy_dir(
        Path::new("../fixtures/library_packages_in_dylint_toml"),
        temp_fixture.path(),
    )
    .unwrap();
    let target_directory = temp_fixture.path().join("target");

    cargo_bin_cmd!("cargo-dylint")
        .current_dir(&temp_fixture)
        .env(env::CARGO_TARGET_DIR, &target_directory)
        .env_remove(env::DYLINT_LIBRARIES_DIR)
        .args(["dylint", "--all"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "\nwarning: `unwrap`s that could be combined\n",
        ));

    let library_path = library_path(
        target_directory.join("dylint/libraries"),
        "../examples/restriction/collapsible_unwrap",
        None,
    );
    assert!(library_path.is_file(), "{}", library_path.display());
}

#[test]
fn library_packages_with_configured_build_directory_and_dylint_link() {
    let temp_fixture = tempdir_in("../fixtures").unwrap();
    copy_dir(
        Path::new("../fixtures/library_packages_in_dylint_toml"),
        temp_fixture.path(),
    )
    .unwrap();
    let build_directory = tempdir().unwrap();

    cargo_bin_cmd!("cargo-dylint")
        .current_dir(&temp_fixture)
        .env(env::CARGO_BUILD_BUILD_DIR, build_directory.path())
        .env(env::DYLINT_LINK_ENABLE_COPY_LIBRARY, "1")
        .args(["dylint", "--all"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "\nwarning: `unwrap`s that could be combined\n",
        ));
}

#[test]
fn libraries_dir_shared_across_workspaces() {
    libraries_dir_shared_across_workspaces_inner(false);
}

#[test]
fn libraries_dir_with_configured_build_directory_and_dylint_link() {
    libraries_dir_shared_across_workspaces_inner(true);
}

fn libraries_dir_shared_across_workspaces_inner(copy_with_dylint_link: bool) {
    let libraries_dir = tempdir().unwrap();
    let build_directory = tempdir().unwrap();
    let library_path = library_path(
        &libraries_dir,
        "../examples/restriction/collapsible_unwrap",
        None,
    );
    let library_plain_path =
        library_path.with_file_name(library_plain_filename("collapsible_unwrap"));
    for first_build in [true, false] {
        let temp_fixture = tempdir_in("../fixtures").unwrap();
        copy_dir(
            Path::new("../fixtures/library_packages_in_dylint_toml"),
            temp_fixture.path(),
        )
        .unwrap();
        let target_directory = temp_fixture.path().join("target");
        let dylint_libraries_dir = target_directory.join("dylint/libraries");
        assert!(
            !dylint_libraries_dir.exists(),
            "copied fixture already contains a `target/dylint/libraries` directory"
        );

        let mut command = cargo_bin_cmd!("cargo-dylint");
        command
            .current_dir(&temp_fixture)
            .env(env::CARGO_TARGET_DIR, &target_directory)
            .env(env::DYLINT_LIBRARIES_DIR, libraries_dir.path())
            .env(
                env::DYLINT_LINK_ENABLE_COPY_LIBRARY,
                if copy_with_dylint_link { "1" } else { "0" },
            )
            .env_remove(env::CARGO_BUILD_BUILD_DIR);
        if copy_with_dylint_link {
            command.env(env::CARGO_BUILD_BUILD_DIR, build_directory.path());
        }
        let assert =
            command
                .args(["dylint", "--all"])
                .assert()
                .success()
                .stderr(predicate::str::contains(
                    "\nwarning: `unwrap`s that could be combined\n",
                ));
        if first_build {
            assert.stderr(predicate::str::contains("Compiling collapsible_unwrap"));
        } else {
            assert.stderr(predicate::str::contains("Compiling").not());
        }

        assert!(!dylint_libraries_dir.exists());

        assert!(library_path.is_file(), "{}", library_path.display());
        assert!(
            library_plain_path.is_file(),
            "{}",
            library_plain_path.display()
        );
    }
}

#[test]
fn libraries_dir_separates_git_revisions() {
    libraries_dir_separates_git_revisions_inner(false);
}

#[test]
fn libraries_dir_separates_git_revisions_with_dylint_link() {
    libraries_dir_separates_git_revisions_inner(true);
}

fn libraries_dir_separates_git_revisions_inner(copy_with_dylint_link: bool) {
    let libraries_dir = tempdir().unwrap();
    let library_dir = tempdir().unwrap();
    new_template(library_dir.path()).unwrap();
    let repository = git2::Repository::init(&library_dir).unwrap();
    let url = url::Url::from_directory_path(dunce::canonicalize(&library_dir).unwrap())
        .unwrap()
        .to_string();

    let first = commit_all(&repository);
    let first_path = library_path(&libraries_dir, &library_dir, Some(&url));
    let object = repository.find_object(first, None).unwrap();
    repository.tag_lightweight("first", &object, false).unwrap();

    let lib_rs_path = library_dir.path().join("src/lib.rs");
    let contents = read_to_string(&lib_rs_path).unwrap();
    write(
        &lib_rs_path,
        contents.replace("description goes here", "second revision"),
    )
    .unwrap();
    let second = commit_all(&repository);
    let second_path = library_path(&libraries_dir, &library_dir, Some(&url));

    for (flag, reference, description, fresh) in [
        ("--rev", first.to_string(), "description goes here", true),
        ("--tag", "first".to_owned(), "description goes here", false),
        ("--rev", second.to_string(), "second revision", true),
        ("--rev", first.to_string(), "description goes here", false),
    ] {
        let temp_fixture = tempdir_in("../fixtures").unwrap();
        copy_dir(
            Path::new("../fixtures/library_packages_in_dylint_toml"),
            temp_fixture.path(),
        )
        .unwrap();
        let command = || {
            let mut command = cargo_bin_cmd!("cargo-dylint");
            command
                .current_dir(&temp_fixture)
                .env(env::CARGO_TARGET_DIR, temp_fixture.path().join("target"))
                .env(env::DYLINT_LIBRARIES_DIR, libraries_dir.path())
                .env(
                    env::DYLINT_LINK_ENABLE_COPY_LIBRARY,
                    if copy_with_dylint_link { "1" } else { "0" },
                )
                // Cargo can reuse the wrong revision when different targets share a build
                // directory. See https://github.com/rust-lang/cargo/issues/12516.
                .env_remove(env::CARGO_BUILD_BUILD_DIR)
                .args(["dylint", "list", "--git", &url, flag, &reference]);
            command
        };
        let assert = command()
            .assert()
            .success()
            .stdout(predicate::str::contains(description));
        if !fresh {
            assert.stderr(predicate::str::contains("Compiling").not());
        }
        command()
            .arg("--no-build")
            .assert()
            .success()
            .stdout(predicate::str::contains(description));
    }

    assert_ne!(first_path, second_path);
    for path in [first_path, second_path] {
        assert!(path.is_file(), "{}", path.display());
    }
}

#[cfg(unix)]
#[test]
fn git_library_lookup_accepts_a_read_only_checkout() {
    use std::{
        fs::{metadata, read_dir, set_permissions},
        os::unix::fs::PermissionsExt,
    };

    let fixture = tempdir().unwrap();
    let root = fixture.path();
    let repository = git2::Repository::init(root.join("library")).unwrap();
    let library = repository.workdir().unwrap();
    create_dir_all(library.join("src")).unwrap();
    write(library.join("src/lib.rs"), "").unwrap();
    write(
        library.join("Cargo.toml"),
        "[package]\nname = \"read_only_lint\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[lib]\ncrate-type = [\"cdylib\"]\n",
    )
    .unwrap();
    create_dir_all(library.join(".cargo")).unwrap();
    write(
        library.join(".cargo/config.toml"),
        "[build]\nbuild-dir = \"scratch-build\"\n",
    )
    .unwrap();
    let revision = commit_all(&repository);
    let url = url::Url::from_directory_path(library).unwrap();

    let consumer = root.join("consumer");
    create_dir_all(consumer.join("src")).unwrap();
    write(consumer.join("src/lib.rs"), "").unwrap();
    write(
        consumer.join("Cargo.toml"),
        format!(
            "[package]\nname = \"consumer\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\
             [workspace.metadata.dylint]\nlibraries = [{{ git = {url:?}, rev = \"{revision}\" }}]\n",
            url = url.as_str(),
        ),
    )
    .unwrap();

    let cargo_home = root.join("cargo-home");
    let list = || {
        let mut command = cargo_bin_cmd!("cargo-dylint");
        command
            .current_dir(&consumer)
            .env("CARGO_HOME", &cargo_home)
            .env(env::CARGO_TARGET_DIR, root.join("target"))
            .env_remove(env::CARGO_BUILD_BUILD_DIR)
            .env_remove(env::DYLINT_LIBRARIES_DIR)
            .args(["dylint", "list"]);
        command
    };
    list()
        .assert()
        .success()
        .stdout(predicate::str::contains("read_only_lint"));

    let mut repositories = read_dir(cargo_home.join("git/checkouts")).unwrap();
    let cached_repository = repositories.next().unwrap().unwrap().path();
    assert!(repositories.next().is_none());
    let mut revisions = read_dir(cached_repository).unwrap();
    let checkout = revisions.next().unwrap().unwrap().path();
    assert!(revisions.next().is_none());

    let original = metadata(&checkout).unwrap().permissions();
    set_permissions(&checkout, std::fs::Permissions::from_mode(0o555)).unwrap();
    let result = list().output();
    let build_result = list()
        .args(["--all", "--lib-path", "missing-test-library"])
        .output();
    set_permissions(&checkout, original).unwrap();

    assert_cmd::assert::OutputAssertExt::assert(result.unwrap())
        .success()
        .stdout(predicate::str::contains("read_only_lint"));
    assert_cmd::assert::OutputAssertExt::assert(build_result.unwrap())
        .failure()
        .stderr(predicate::str::contains(
            "Could not find `--path missing-test-library`",
        ));
    assert!(!checkout.join("Cargo.lock").exists());
    assert!(!checkout.join("scratch-build").exists());
}

#[test]
fn git_library_build_units_follow_the_revision() {
    let fixture = tempdir().unwrap();
    let root = fixture.path();
    let repository = git2::Repository::init(root.join("library")).unwrap();
    let library = repository.workdir().unwrap();
    let url = url::Url::from_directory_path(library).unwrap();
    let consumer = root.join("consumer");
    let manifest = consumer.join("Cargo.toml");

    for (package, name, extra) in [
        (consumer.as_path(), "consumer", "[workspace]"),
        (
            library,
            "revision_lint",
            concat!(
                "[workspace]\n",
                "[lib]\ncrate-type = [\"cdylib\"]\n",
                "[dependencies]\nrevision_facts = { path = \"facts\" }",
            ),
        ),
        (library.join("facts").as_path(), "revision_facts", ""),
    ] {
        create_dir_all(package.join("src")).unwrap();
        write(
            package.join("Cargo.toml"),
            format!(
                "[package]\nname = {name:?}\nversion = \"0.1.0\"\nedition = \"2024\"\n{extra}\n"
            ),
        )
        .unwrap();
    }
    write(consumer.join("src/lib.rs"), "").unwrap();
    let consumer_manifest = read_to_string(&manifest).unwrap();

    let select = |revision| {
        write(
            &manifest,
            format!(
                "{consumer_manifest}\n[workspace.metadata.dylint]\nlibraries = [{{ git = {url:?}, rev = \"{revision}\" }}]\n",
                url = url.as_str(),
            ),
        )
        .unwrap();
    };
    let command = || {
        let mut command = cargo_bin_cmd!("cargo-dylint");
        command
            .current_dir(&consumer)
            .env("CARGO_HOME", root.join("cargo-home"))
            .env(env::CARGO_TARGET_DIR, root.join("target"))
            .env(env::CARGO_BUILD_BUILD_DIR, root.join("build"))
            .env_remove(env::DYLINT_LIBRARIES_DIR)
            .args(["dylint", "list"]);
        command
    };

    let lint_manifest = library.join("Cargo.toml");
    let lint_contents = read_to_string(&lint_manifest).unwrap();
    let revisions = [("first", "0.1.0"), ("second", "0.1.1")].map(|(function, version)| {
        write(&lint_manifest, lint_contents.replace("0.1.0", version)).unwrap();
        write(
            library.join("facts/src/lib.rs"),
            format!("pub fn {function}() {{}}"),
        )
        .unwrap();
        write(
            library.join("src/lib.rs"),
            format!("pub fn check() {{ revision_facts::{function}(); }}"),
        )
        .unwrap();
        let revision = commit_all(&repository);
        select(revision);
        // Resolve both checkouts before compiling so the second checkout's sources
        // are older than the first build's dep-info.
        command()
            .assert()
            .success()
            .stdout(predicate::str::contains("revision_lint"));
        revision
    });

    for (revision, fresh) in [
        (revisions[0], false),
        (revisions[1], false),
        (revisions[1], true),
    ] {
        select(revision);
        // A missing explicit library stops resolution after the Git build. The
        // fixture needs neither a compiler driver nor registry dependencies.
        let assert = command()
            .args(["--all", "--lib-path", "missing-test-library"])
            .assert()
            .failure()
            .stderr(predicate::str::contains(
                "Could not find `--path missing-test-library`",
            ));
        if fresh {
            assert.stderr(predicate::str::contains("Compiling").not());
        } else {
            assert.stderr(predicate::str::contains("Compiling revision_facts"));
        }
    }
}

#[test]
fn git_library_builds_share_one_source_tree_per_checkout() {
    let fixture = tempdir().unwrap();
    let root = fixture.path();
    let repository = git2::Repository::init(root.join("lint")).unwrap();
    let library = repository.workdir().unwrap();
    write(
        library.join("Cargo.toml"),
        "[workspace]\nmembers = [\"lint-first\", \"lint-second\"]\n",
    )
    .unwrap();
    for member in ["lint-first", "lint-second"] {
        let package = library.join(member);
        create_dir_all(package.join("src")).unwrap();
        write(package.join("src/lib.rs"), "").unwrap();
        write(
            package.join("Cargo.toml"),
            format!("[package]\nname = {member:?}\nversion = \"0.1.0\"\nedition = \"2024\"\n[lib]\ncrate-type = [\"cdylib\"]\n"),
        )
        .unwrap();
    }
    let revision = commit_all(&repository);
    write_git_library_consumer(
        root,
        library,
        &format!("rev = \"{revision}\", pattern = \"lint-*\""),
    );
    git_library_list_command(root).assert().success();

    // Run both processes against the warm checkout and an empty library build cache.
    let start = || {
        git_library_list_command(root)
            .args(["--all", "--lib-path", "missing-test-library"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let first = start();
    let second = start();
    for child in [first, second] {
        child
            .wait_with_output()
            .unwrap()
            .assert()
            .failure()
            .stderr(predicate::str::contains(
                "Could not find `--path missing-test-library`",
            ));
    }

    let libraries = root.join("target/dylint/libraries");
    let members: Vec<_> = std::fs::read_dir(libraries)
        .unwrap()
        .flat_map(|entry| std::fs::read_dir(entry.unwrap().path()).unwrap())
        .map(|tree| tree.unwrap().path().join("lint-first/src/lib.rs"))
        .filter(|member| member.is_file())
        .collect();
    assert_eq!(members.len(), 1, "{members:?}");
    #[cfg(unix)]
    assert!(members[0].is_symlink());
    assert!(!git_library_checkout(root).join("Cargo.lock").exists());
}

#[test]
fn git_library_builds_with_older_cargo_and_no_current_lockfile() {
    for lock in [None, Some("version = 4\n")] {
        let fixture = tempdir().unwrap();
        let root = fixture.path();
        let repo = init_git_library(root, "old_lint", "", "");
        let library = repo.workdir().unwrap();
        write(
            library.join("rust-toolchain.toml"),
            "[toolchain]\nchannel = \"1.95.0\"\n",
        )
        .unwrap();
        if let Some(lock) = lock {
            write(library.join("Cargo.lock"), lock).unwrap();
        }
        let revision = commit_all(&repo);
        write_git_library_consumer(root, library, &format!("rev = \"{revision}\""));
        git_library_list_command(root).assert().success();
        let checkout_lock = git_library_checkout(root).join("Cargo.lock");
        #[cfg(unix)]
        if lock.is_some() {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&checkout_lock, std::fs::Permissions::from_mode(0o444))
                .unwrap();
        }
        assert_git_library_build(git_library_list_command(root));
        assert_eq!(read_to_string(checkout_lock).ok().as_deref(), lock);
    }
}

#[test]
fn git_library_stable_lookup_accepts_a_nightly_manifest() {
    let fixture = tempdir().unwrap();
    let root = fixture.path();
    let repo = init_git_library(root, "nightly_lint", "", "");
    let library = repo.workdir().unwrap();
    let manifest = library.join("Cargo.toml");
    write(
        &manifest,
        format!(
            "cargo-features = [\"codegen-backend\"]\n{}",
            read_to_string(&manifest).unwrap()
        ),
    )
    .unwrap();
    write(
        library.join("rust-toolchain.toml"),
        "[toolchain]\nchannel = \"nightly-2026-12-10\"\n",
    )
    .unwrap();
    let revision = commit_all(&repo);
    write_git_library_consumer(root, library, &format!("rev = \"{revision}\""));
    for _ in 0..2 {
        git_library_list_command(root)
            .assert()
            .success()
            .stdout(predicate::str::contains("nightly_lint"));
    }
}

#[test]
fn git_library_uses_the_configured_lockfile() {
    assert_git_dependency_selection(true);
}

#[test]
fn git_library_keeps_the_resolved_git_dependency() {
    assert_git_dependency_selection(false);
}

fn assert_git_dependency_selection(configured_lockfile: bool) {
    let fixture = tempdir().unwrap();
    let root = fixture.path();
    let dependency = git2::Repository::init(root.join("dependency")).unwrap();
    let dep = dependency.workdir().unwrap();
    create_dir_all(dep.join("src")).unwrap();
    write(
        dep.join("Cargo.toml"),
        "[package]\nname = \"dep\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    write(dep.join("src/lib.rs"), "pub fn first() {}").unwrap();
    let first = commit_all(&dependency);
    let url = url::Url::from_directory_path(dep).unwrap();
    let repo = init_git_library(
        root,
        "pinned_lint",
        &format!("[dependencies]\ndep = {{ git = {:?} }}", url.as_str()),
        "pub fn check() { dep::first(); }",
    );
    let library = repo.workdir().unwrap();
    if configured_lockfile {
        let lock_root = root.join("configured");
        create_dir_all(&lock_root).unwrap();
        let config_dir = library.join(".cargo");
        create_dir_all(&config_dir).unwrap();
        let lock = lock_root.join("Cargo.lock");
        write(
            config_dir.join("config.toml"),
            format!("[resolver]\nlockfile-path = {:?}\n", lock.to_str().unwrap()),
        )
        .unwrap();
        std::process::Command::new(env!("CARGO"))
            .current_dir(library)
            .env("CARGO_HOME", root.join("cargo-home"))
            .arg("generate-lockfile")
            .success()
            .unwrap();
        assert!(read_to_string(&lock).unwrap().contains(&first.to_string()));
    }
    let revision = commit_all(&repo);
    write_git_library_consumer(root, library, &format!("rev = \"{revision}\""));
    if !configured_lockfile {
        assert_git_library_build(git_library_list_command(root));
    }
    write(dep.join("src/lib.rs"), "pub fn second() {}").unwrap();
    commit_all(&dependency);
    assert_git_library_build(git_library_list_command(root));
    assert!(!git_library_checkout(root).join("Cargo.lock").exists());
}

#[test]
fn git_library_ignores_a_lookalike_checkout() {
    let fixture = tempdir().unwrap();
    let root = fixture.path();
    let repo = init_git_library(root, "actual_lint", "", "");
    let revision = commit_all(&repo);
    write_git_library_consumer(
        root,
        repo.workdir().unwrap(),
        &format!("rev = \"{revision}\""),
    );
    git_library_list_command(root).assert().success();
    let checkout = git_library_checkout(root);
    let lookalike = checkout.with_file_name(&revision.to_string()[..3]);
    let moved = root.join("original-checkout");
    std::fs::rename(&checkout, &moved).unwrap();
    create_dir_all(&lookalike).unwrap();
    copy_dir(&moved, &lookalike).unwrap();
    std::fs::rename(moved, checkout).unwrap();
    let manifest = lookalike.join("Cargo.toml");
    write(
        &manifest,
        read_to_string(&manifest)
            .unwrap()
            .replace("actual_lint", "stale_lint"),
    )
    .unwrap();
    git_library_list_command(root).assert().success().stdout(
        predicate::str::contains("actual_lint").and(predicate::str::contains("stale_lint").not()),
    );
}

#[cfg(unix)]
#[test]
fn git_library_uses_the_checkout_selected_before_a_ref_moves() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = tempdir().unwrap();
    let root = fixture.path();
    let repo = init_git_library(root, "tag_lint", "", "");
    let library = repo.workdir().unwrap();
    let first = commit_all(&repo);
    repo.tag_lightweight("selected", &repo.find_object(first, None).unwrap(), false)
        .unwrap();
    let manifest = library.join("Cargo.toml");
    write(
        &manifest,
        read_to_string(&manifest)
            .unwrap()
            .replace("tag_lint", "branch_lint"),
    )
    .unwrap();
    let second = commit_all(&repo);
    repo.branch("tags/selected", &repo.find_commit(second).unwrap(), false)
        .unwrap();

    write_git_library_consumer(root, library, "branch = \"tags/selected\"");
    git_library_list_command(root)
        .assert()
        .success()
        .stdout(predicate::str::contains("branch_lint"));
    let db = git_library_checkout(root)
        .parent()
        .unwrap()
        .file_name()
        .unwrap()
        .to_owned();
    let database = root.join("cargo-home/git/db").join(db);
    write_git_library_consumer(root, library, "tag = \"selected\"");

    // Move the ref after Cargo has selected a checkout and before Dylint sees the result.
    let shims = root.join("shims");
    create_dir_all(&shims).unwrap();
    for (name, script) in [
        (
            "rustup",
            "#!/bin/sh\nif [ \"$*\" = '+stable which cargo' ]; then\n  printf '%s\\n' \"$TEST_PROBE\"\nelse\n  PATH=\"$TEST_PATH\" exec rustup \"$@\"\nfi\n",
        ),
        (
            "probe",
            "#!/bin/sh\n\"$TEST_CARGO\" \"$@\"\nresult=$?\ngit --git-dir=\"$TEST_DB\" update-ref refs/remotes/origin/tags/selected \"$TEST_BRANCH\" || exit 127\nexit \"$result\"\n",
        ),
    ] {
        let path = shims.join(name);
        write(&path, script).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = std::env::var_os("PATH").unwrap();
    let paths =
        std::env::join_paths(std::iter::once(shims.clone()).chain(std::env::split_paths(&path)))
            .unwrap();
    git_library_list_command(root)
        .env("PATH", paths)
        .env("TEST_PATH", path)
        .env("TEST_PROBE", shims.join("probe"))
        .env("TEST_CARGO", cargo::stable_cargo_path())
        .env("TEST_DB", &database)
        .env("TEST_BRANCH", second.to_string())
        .assert()
        .success()
        .stdout(
            predicate::str::contains("tag_lint").and(predicate::str::contains("branch_lint").not()),
        );
    let db = git2::Repository::open_bare(database).unwrap();
    assert_eq!(
        db.refname_to_id("refs/remotes/origin/tags/selected")
            .unwrap(),
        second
    );
}

fn init_git_library(root: &Path, name: &str, extra: &str, source: &str) -> git2::Repository {
    let repo = git2::Repository::init(root.join("lint")).unwrap();
    let library = repo.workdir().unwrap();
    create_dir_all(library.join("src")).unwrap();
    write(library.join("src/lib.rs"), source).unwrap();
    write(
        library.join("Cargo.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[lib]\ncrate-type = [\"cdylib\"]\n{extra}\n"),
    )
    .unwrap();
    repo
}

fn write_git_library_consumer(root: &Path, library: &Path, selector: &str) {
    let consumer = root.join("consumer");
    create_dir_all(consumer.join("src")).unwrap();
    write(consumer.join("src/lib.rs"), "").unwrap();
    let url = url::Url::from_directory_path(library).unwrap();
    write(
        consumer.join("Cargo.toml"),
        format!(
            "[package]\nname = \"consumer\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[workspace.metadata.dylint]\nlibraries = [{{ git = {:?}, {selector} }}]\n",
            url.as_str(),
        ),
    )
    .unwrap();
}

fn git_library_checkout(root: &Path) -> PathBuf {
    let home = root.join("cargo-home/git/checkouts");
    for repository in std::fs::read_dir(home).unwrap() {
        let repository = repository.unwrap();
        if repository
            .file_name()
            .to_string_lossy()
            .starts_with("lint-")
        {
            return std::fs::read_dir(repository.path())
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
        }
    }
    panic!("Could not find cached lint checkout");
}

fn git_library_list_command(root: &Path) -> Command {
    let mut command = Command::new(cargo_bin!("cargo-dylint"));
    command
        .current_dir(root.join("consumer"))
        .env("CARGO_HOME", root.join("cargo-home"))
        .env(env::CARGO_TARGET_DIR, root.join("target"))
        .env_remove(env::CARGO_BUILD_BUILD_DIR)
        .env_remove(env::CARGO_RESOLVER_LOCKFILE_PATH)
        .env_remove(env::DYLINT_LIBRARIES_DIR)
        .args(["dylint", "list"]);
    command
}

fn assert_git_library_build(mut command: Command) {
    command
        .args(["--all", "--lib-path", "missing-test-library"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "Could not find `--path missing-test-library`",
        ));
}

fn commit_all(repository: &git2::Repository) -> git2::Oid {
    let signature = git2::Signature::now("Test", "test@example.com").unwrap();
    let mut index = repository.index().unwrap();
    index
        .add_all(["."], git2::IndexAddOption::DEFAULT, None)
        .unwrap();
    let oid = index.write_tree().unwrap();
    let tree = repository.find_tree(oid).unwrap();
    let parent = repository
        .head()
        .ok()
        .map(|head| head.peel_to_commit().unwrap());
    repository
        .commit(
            Some("HEAD"),
            &signature,
            &signature,
            "Test library revision",
            &tree,
            &parent.iter().collect::<Vec<_>>(),
        )
        .unwrap()
}

fn library_path(
    libraries_dir: impl AsRef<Path>,
    package_root: impl AsRef<Path>,
    git: Option<&str>,
) -> PathBuf {
    let package_root = dunce::canonicalize(package_root).unwrap();
    let metadata = cargo::metadata(&package_root).unwrap();
    let package = cargo::package_with_root(&metadata, &package_root).unwrap();
    let toolchain = active_toolchain(&package_root).unwrap();
    let target_directory = dylint::__library_package_target_directory_inner(
        libraries_dir,
        &package,
        &toolchain,
        package_root,
        git,
    )
    .unwrap();
    library_path_with_toolchain(&target_directory, "release", &package.name, &toolchain)
}

#[test]
fn libraries_dir_must_be_absolute() {
    for path in ["", "relative/path"] {
        cargo_bin_cmd!("cargo-dylint")
            .current_dir("../fixtures/library_packages_in_dylint_toml")
            .env(env::DYLINT_LIBRARIES_DIR, path)
            .args(["dylint", "list"])
            .assert()
            .failure()
            .stderr(predicate::str::contains(format!(
                "DYLINT_LIBRARIES_DIR contains `{path}`, which is not absolute"
            )));
    }
}

#[test]
fn library_packages_with_rust_toolchain() {
    let tempdir = tempdir().unwrap();
    let checkout = dunce::canonicalize("..").unwrap();
    let repo = git2::Repository::open(&checkout).unwrap();
    let rev = repo.head().unwrap().peel_to_commit().unwrap().id();
    let url = url::Url::from_directory_path(checkout).unwrap();

    let assert = cargo_bin_cmd!("cargo-dylint")
        .current_dir("../fixtures/library_packages_with_rust_toolchain")
        .env(env::RUST_LOG, "debug")
        // smoelius: Use a temporary target directory to shorten build directory paths for Windows.
        .env(env::CARGO_TARGET_DIR, &*tempdir.path().to_string_lossy())
        .args([
            "dylint",
            "--git",
            url.as_str(),
            "--rev",
            &rev.to_string(),
            "--pattern",
            "examples/general",
        ])
        .assert()
        .success();

    if cfg!(unix) {
        assert.stderr(predicate::str::contains(format!(
            "{:?} \"fetch\"",
            cargo::stable_cargo_path(),
        )));
    }
}

#[test]
fn list() {
    let tempdir = tempdir().unwrap();

    cargo::init("package `list_test`")
        .build()
        .current_dir(&tempdir)
        .args(["--name", "list_test"])
        .success()
        .unwrap();

    let mut file = OpenOptions::new()
        .append(true)
        .open(tempdir.path().join("Cargo.toml"))
        .unwrap();

    write!(
        file,
        r#"
[[workspace.metadata.dylint.libraries]]
git = "https://github.com/trailofbits/dylint"
pattern = "examples/general/crate_wide_allow"
"#,
    )
    .unwrap();

    cargo_bin_cmd!("cargo-dylint")
        .current_dir(&tempdir)
        .env_remove(env::DYLINT_LIBRARIES_DIR)
        .args(["dylint", "list"])
        .assert()
        .success()
        .stdout(predicate::str::contains("<unbuilt>"));
}

/// Verify that changes to workspace metadata cause the lints to be rerun.
#[test]
fn metadata_change() {
    let tempdir = tempdir().unwrap();

    cargo::init("package `metadata_change_test`")
        .build()
        .current_dir(&tempdir)
        .args(["--name", "metadata_change_test"])
        .success()
        .unwrap();

    isolate(tempdir.path()).unwrap();

    let mut file = OpenOptions::new()
        .append(true)
        .open(tempdir.path().join("Cargo.toml"))
        .unwrap();

    let path_spec = toml::Value::String(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../examples/general/crate_wide_allow"
        )
        .to_owned(),
    );

    write!(
        file,
        r"
    [[workspace.metadata.dylint.libraries]]
    path = {path_spec}
    "
    )
    .unwrap();

    cargo_bin_cmd!("cargo-dylint")
        .current_dir(&tempdir)
        .args(["dylint", "--all"])
        .assert()
        .success()
        .stderr(predicate::str::contains("Checking metadata_change_test"));

    cargo_bin_cmd!("cargo-dylint")
        .current_dir(&tempdir)
        .args(["dylint", "--all"])
        .assert()
        .success()
        .stderr(predicate::str::contains("Checking metadata_change_test").not());

    let path_spec = toml::Value::String(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../examples/restriction/question_mark_in_expression"
        )
        .to_owned(),
    );

    write!(
        file,
        r"
        [[workspace.metadata.dylint.libraries]]
        path = {path_spec}
        "
    )
    .unwrap();

    cargo_bin_cmd!("cargo-dylint")
        .current_dir(&tempdir)
        .args(["dylint", "--all"])
        .assert()
        .success()
        .stderr(predicate::str::contains("Checking metadata_change_test"));
}

#[test]
fn multiple_patterns() {
    cargo_bin_cmd!("cargo-dylint")
        .args([
            "dylint",
            "list",
            "--path",
            "../examples/general",
            "--pattern",
            "abs_home_path",
            "--pattern",
            "crate_wide_allow",
        ])
        .assert()
        .success()
        .stdout(
            predicate::str::contains("abs_home_path")
                .and(predicate::str::contains("crate_wide_allow")),
        );
}

#[test]
fn no_metadata_with_path() {
    cargo_bin_cmd!("cargo-dylint")
        .args([
            "dylint",
            "list",
            "--no-metadata",
            "--path",
            "../examples/general",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "`--git` or `--path` cannot be used with `--no-metadata`",
        ));
}

#[test]
fn nonexistent_git_library() {
    let tempdir = tempdir().unwrap();

    cargo::init("package `nonexistent_git_library_test`")
        .build()
        .current_dir(&tempdir)
        .args(["--name", "nonexistent_git_library_test"])
        .success()
        .unwrap();

    let mut file = OpenOptions::new()
        .append(true)
        .open(tempdir.path().join("Cargo.toml"))
        .unwrap();

    write!(
        file,
        r#"
[[workspace.metadata.dylint.libraries]]
git = "https://github.com/trailofbits/dylint"
pattern = "examples/general/crate_wide_allow"
"#
    )
    .unwrap();

    cargo_bin_cmd!("cargo-dylint")
        .current_dir(&tempdir)
        .args(["dylint", "--all"])
        .assert()
        .success();

    write!(
        file,
        r#"
[[workspace.metadata.dylint.libraries]]
git = "https://github.com/trailofbits/dylint"
pattern = "examples/general/nonexistent_library"
"#
    )
    .unwrap();

    cargo_bin_cmd!("cargo-dylint")
        .current_dir(&tempdir)
        .args(["dylint", "--all"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("No paths matched"));
}

#[test]
fn nonexistent_path_library() {
    let tempdir = tempdir().unwrap();

    cargo::init("package `nonexistent_path_library_test`")
        .build()
        .current_dir(&tempdir)
        .args(["--name", "nonexistent_path_library_test"])
        .success()
        .unwrap();

    isolate(tempdir.path()).unwrap();

    let mut file = OpenOptions::new()
        .append(true)
        .open(tempdir.path().join("Cargo.toml"))
        .unwrap();

    let path_spec = toml::Value::String(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../examples/general/crate_wide_allow"
        )
        .to_owned(),
    );

    write!(
        file,
        r"
[[workspace.metadata.dylint.libraries]]
path = {path_spec}
"
    )
    .unwrap();

    cargo_bin_cmd!("cargo-dylint")
        .current_dir(&tempdir)
        .args(["dylint", "--all"])
        .assert()
        .success();

    let path_spec = toml::Value::String(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../examples/general/nonexistent_library"
        )
        .to_owned(),
    );

    write!(
        file,
        r"
[[workspace.metadata.dylint.libraries]]
path = {path_spec}
"
    )
    .unwrap();

    cargo_bin_cmd!("cargo-dylint")
        .current_dir(&tempdir)
        .args(["dylint", "--all"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("No library packages found in"));
}

/// Verify that changes to `RUSTFLAGS` do not cause workspace metadata entries to be rebuilt.
#[test]
fn rustflags_change() {
    let tempdir = tempdir().unwrap();

    cargo::init("package `rustflags_change_test`")
        .build()
        .current_dir(&tempdir)
        .args(["--name", "rustflags_change_test"])
        .success()
        .unwrap();

    isolate(tempdir.path()).unwrap();

    let mut file = OpenOptions::new()
        .append(true)
        .open(tempdir.path().join("Cargo.toml"))
        .unwrap();

    let path_spec = toml::Value::String(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../examples/general/crate_wide_allow"
        )
        .to_owned(),
    );

    write!(
        file,
        r"
[[workspace.metadata.dylint.libraries]]
path = {path_spec}
"
    )
    .unwrap();

    cargo_bin_cmd!("cargo-dylint")
        .current_dir(&tempdir)
        .env_remove(env::DYLINT_LIBRARIES_DIR)
        .args(["dylint", "--all"])
        .assert()
        .success()
        .stderr(predicate::str::contains("Compiling"));

    cargo_bin_cmd!("cargo-dylint")
        .current_dir(&tempdir)
        .env_remove(env::DYLINT_LIBRARIES_DIR)
        .env(env::RUSTFLAGS, "--verbose")
        .args(["dylint", "--all"])
        .assert()
        .success()
        .stderr(predicate::str::contains("Compiling").not());
}

#[test]
fn unknown_keys() {
    let tempdir = tempdir().unwrap();

    cargo::init("package `unknown_keys_test`")
        .build()
        .current_dir(&tempdir)
        .args(["--name", "unknown_keys_test"])
        .success()
        .unwrap();

    let mut file = OpenOptions::new()
        .append(true)
        .open(tempdir.path().join("Cargo.toml"))
        .unwrap();

    write!(
        file,
        r#"
[[workspace.metadata.dylint.libraries]]
git = "https://github.com/trailofbits/dylint"
pattern = "examples/general/crate_wide_allow"
"#,
    )
    .unwrap();

    cargo_bin_cmd!("cargo-dylint")
        .current_dir(&tempdir)
        .args(["dylint", "--all"])
        .assert()
        .success();

    writeln!(file, r#"revision = "{REV}""#).unwrap();

    cargo_bin_cmd!("cargo-dylint")
        .current_dir(&tempdir)
        .args(["dylint", "--all"])
        .assert()
        .failure()
        .stderr(predicate::str::is_match(r"Unknown library keys:\r?\n\s*revision\r?\n").unwrap());
}
