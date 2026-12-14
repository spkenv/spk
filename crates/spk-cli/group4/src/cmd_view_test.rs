// Copyright (c) Contributors to the SPK project.
// SPDX-License-Identifier: Apache-2.0
// https://github.com/spkenv/spk

use std::fs::File;
use std::io::Write;
use std::sync::{Arc, Mutex};

use clap::Parser;
use rstest::{fixture, rstest};
use spfs::RemoteAddress;
use spfs::config::Remote;
use spfs::runtime::makedirs_with_perms;
use spk_cli_common::Run;
use spk_schema::ident_component::Component;
use spk_schema::{BuildIdent, recipe, spec};
use spk_storage::fixtures::*;

use super::{View, pick_first_build};

#[derive(Parser)]
struct Opt {
    #[clap(flatten)]
    view: View,
}

#[fixture]
pub fn tmpdir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("spk-test-")
        .tempdir()
        .expect("create a temp directory for test files")
}

pub fn init_logging() {
    let sub = tracing_subscriber::FmtSubscriber::builder()
        .with_ansi_sanitization(false)
        .with_env_filter("spk_workspace=trace,debug")
        .without_time()
        .with_test_writer()
        .finish();
    let _ = tracing::subscriber::set_global_default(sub);
}

// The use of the --workspace flag in these tests is meant to simulate the
// default behavior without the flag, which defaults to using ".", but these
// tests want to avoid changing the current working directory during test
// execution, so the tests don't need to be serialized or have to worry about
// changing the current working directory back to the original value.

#[rstest]
#[tokio::test]
async fn view_on_filename_and_default_workspace(tmpdir: tempfile::TempDir) {
    init_logging();

    let full_name = tmpdir.path().join("package.spk.yaml");

    let mut file = File::create(&full_name).unwrap();
    file.write_all(
        r#"
pkg: test/1.0.0
api: v0/package
"#
        .as_bytes(),
    )
    .unwrap();

    let mut opt = Opt::try_parse_from([
        "view",
        "-vvv",
        "--workspace",
        &tmpdir.path().to_string_lossy(),
        // A straight `spk info package.spk.yaml` fails with "Failed to parse
        // request" and/or "yaml was expected to contain a list of requests"
        // but using the `--variants` flag still does something expected.
        "--variants",
        &full_name.to_string_lossy(),
    ])
    .unwrap();
    opt.view.run().await.unwrap();
}

#[rstest]
#[tokio::test]
async fn view_on_filename_and_default_workspace_and_garbage_file(tmpdir: tempfile::TempDir) {
    init_logging();

    let full_name = tmpdir.path().join("package.spk.yaml");

    let mut file = File::create(&full_name).unwrap();
    file.write_all(
        r#"
pkg: test/1.0.0
api: v0/package
"#
        .as_bytes(),
    )
    .unwrap();

    let mut file = File::create(tmpdir.path().join("garbage.spk.yaml")).unwrap();
    file.write_all(
        r#"
this isn't a recipe file
"#
        .as_bytes(),
    )
    .unwrap();

    let mut opt = Opt::try_parse_from([
        "view",
        "-vvv",
        "--workspace",
        &tmpdir.path().to_string_lossy(),
        // A straight `spk info package.spk.yaml` fails with "Failed to parse
        // request" and/or "yaml was expected to contain a list of requests"
        // but using the `--variants` flag still does something expected.
        "--variants",
        &full_name.to_string_lossy(),
    ])
    .unwrap();
    opt.view.run().await.unwrap();
}

#[rstest]
#[tokio::test]
async fn view_on_filename_in_sibling_dir_and_default_workspace(
    #[from(tmpdir)] tmpdir1: tempfile::TempDir,
    #[from(tmpdir)] tmpdir2: tempfile::TempDir,
) {
    init_logging();

    let full_name = tmpdir1.path().join("package.spk.yaml");

    let mut file = File::create(&full_name).unwrap();
    file.write_all(
        r#"
pkg: test/1.0.0
api: v0/package
"#
        .as_bytes(),
    )
    .unwrap();

    let mut opt = Opt::try_parse_from([
        "view",
        "-vvv",
        "--workspace",
        &tmpdir2.path().to_string_lossy(),
        // A straight `spk info package.spk.yaml` fails with "Failed to parse
        // request" and/or "yaml was expected to contain a list of requests"
        // but using the `--variants` flag still does something expected.
        "--variants",
        &full_name.to_string_lossy(),
    ])
    .unwrap();
    opt.view.run().await.unwrap();
}

#[rstest]
#[tokio::test]
async fn view_on_filename_in_subdir_and_default_workspace(tmpdir: tempfile::TempDir) {
    init_logging();

    makedirs_with_perms(tmpdir.path().join("subdir"), 0o777).unwrap();

    let full_name = tmpdir.path().join("subdir").join("package.spk.yaml");

    let mut file = File::create(&full_name).unwrap();
    file.write_all(
        r#"
pkg: test/1.0.0
api: v0/package
"#
        .as_bytes(),
    )
    .unwrap();

    let mut opt = Opt::try_parse_from([
        "view",
        "-vvv",
        "--workspace",
        &tmpdir.path().to_string_lossy(),
        // A straight `spk info package.spk.yaml` fails with "Failed to parse
        // request" and/or "yaml was expected to contain a list of requests"
        // but using the `--variants` flag still does something expected.
        "--variants",
        &full_name.to_string_lossy(),
    ])
    .unwrap();
    opt.view.run().await.unwrap();
}

#[rstest]
#[tokio::test]
async fn view_on_filename_and_unrelated_workspace(tmpdir: tempfile::TempDir) {
    init_logging();

    let full_name = tmpdir.path().join("package.spk.yaml");

    let mut file = File::create(&full_name).unwrap();
    file.write_all(
        r#"
pkg: test/1.0.0
api: v0/package
"#
        .as_bytes(),
    )
    .unwrap();

    // This workspace intentionally does not reference package.spk.yaml.
    let mut file = File::create(tmpdir.path().join("workspace.spk.yaml")).unwrap();
    file.write_all(
        r#"
api: v0/workspace
recipes: []
"#
        .as_bytes(),
    )
    .unwrap();

    let mut opt = Opt::try_parse_from([
        "view",
        "-vvv",
        "--workspace",
        &tmpdir.path().to_string_lossy(),
        // A straight `spk info package.spk.yaml` fails with "Failed to parse
        // request" and/or "yaml was expected to contain a list of requests"
        // but using the `--variants` flag still does something expected.
        "--variants",
        &full_name.to_string_lossy(),
    ])
    .unwrap();
    opt.view.run().await.unwrap();
}

#[rstest]
#[tokio::test]
async fn view_on_workspace_filename_and_existing_workspace(tmpdir: tempfile::TempDir) {
    init_logging();

    let full_name = tmpdir.path().join("workspace.spk.yaml");

    let mut file = File::create(&full_name).unwrap();
    file.write_all(
        r#"
api: v0/workspace
recipes: []
"#
        .as_bytes(),
    )
    .unwrap();

    let mut opt = Opt::try_parse_from([
        "view",
        "-vvv",
        "--workspace",
        &tmpdir.path().to_string_lossy(),
        // A straight `spk info package.spk.yaml` fails with "Failed to parse
        // request" and/or "yaml was expected to contain a list of requests"
        // but using the `--variants` flag still does something expected.
        //
        // Doing `--variants` on a workspace file is meaningless but this test
        // demonstrates how this fails with a "file does not exist" error when
        // the file does exist.
        "--variants",
        &full_name.to_string_lossy(),
    ])
    .unwrap();
    let err = opt
        .view
        .run()
        .await
        .expect_err("--variants should fail on a workspace file");

    assert!(
        !err.to_string().contains("did not find package template"),
        "Expected error to not contain 'did not find package template', got: {}",
        err,
    );
}

#[rstest]
#[case(&["view", "python/3.7.3"], false)]
#[case(&["view", "--recipe", "python/3.7.3"], true)]
fn recipe_flag_parsing(#[case] args: &[&str], #[case] expected: bool) {
    let opt = Opt::try_parse_from(args).expect("args should parse");
    assert_eq!(opt.view.recipe, expected);
}

fn build_idents(idents: &[&str]) -> Vec<BuildIdent> {
    idents
        .iter()
        .map(|i| i.parse().expect("valid build ident"))
        .collect()
}

#[test]
fn pick_first_build_empty() {
    assert!(pick_first_build(&[]).is_none());
}

#[rstest]
#[case(&["my-pkg/1.0.0/BGSHW3CN", "my-pkg/1.0.0/AAAAAAAA"], "my-pkg/1.0.0/AAAAAAAA")]
#[case(&["my-pkg/1.0.0/AAAAAAAA", "my-pkg/1.0.0/BGSHW3CN"], "my-pkg/1.0.0/AAAAAAAA")]
fn pick_first_build_is_order_independent(#[case] builds: &[&str], #[case] expected: &str) {
    let builds = build_idents(builds);
    assert_eq!(pick_first_build(&builds).unwrap().to_string(), expected);
}

#[test]
fn pick_first_build_prefers_real_over_embedded() {
    let builds = build_idents(&[
        "my-pkg/1.0.0/embedded[parent/1.0.0/BGSHW3CN]",
        "my-pkg/1.0.0/ZZZZZZZZ",
    ]);
    assert!(!pick_first_build(&builds).unwrap().is_embedded());
    let reversed: Vec<_> = builds.into_iter().rev().collect();
    assert!(!pick_first_build(&reversed).unwrap().is_embedded());
}

/// Publish a recipe and/or a build of `my-pkg/1.0.0` into a fresh "origin".
/// What `setup_repo` publishes for `my-pkg/1.0.0`
#[derive(Clone, Copy)]
enum Contents {
    RecipeAndBuilds,
    RecipeOnly,
    BuildsOnly,
}

async fn setup_repo(rt: &mut RuntimeLock, contents: Contents) -> TempRepo {
    let with_recipe = matches!(contents, Contents::RecipeAndBuilds | Contents::RecipeOnly);
    let with_build = matches!(contents, Contents::RecipeAndBuilds | Contents::BuildsOnly);
    let remote_repo = spfsrepo().await;
    rt.add_remote_repo(
        "origin",
        Remote::Address(RemoteAddress {
            address: remote_repo.address().clone(),
        }),
    )
    .unwrap();
    if with_recipe {
        remote_repo
            .publish_recipe(&recipe!({"pkg": "my-pkg/1.0.0"}))
            .await
            .unwrap();
    }
    if with_build {
        // Two builds, so the tests can tell which one is picked as "first".
        for build in ["BGSHW3CN", "AAAAAAAA"] {
            remote_repo
                .publish_package(
                    &spec!({"pkg": format!("my-pkg/1.0.0/{build}")}),
                    &vec![(Component::Run, empty_layer_digest())]
                        .into_iter()
                        .collect(),
                )
                .await
                .unwrap();
        }
    }
    // Callers must keep the repo alive for the duration of the test.
    remote_repo
}

#[rstest]
#[case::recipe_and_build(Contents::RecipeAndBuilds, &["view", "my-pkg/1.0.0"])]
#[case::recipe_and_build_flag(Contents::RecipeAndBuilds, &["view", "--recipe", "my-pkg/1.0.0"])]
#[case::recipe_only(Contents::RecipeOnly, &["view", "my-pkg/1.0.0"])]
#[case::recipe_only_flag(Contents::RecipeOnly, &["view", "--recipe", "my-pkg/1.0.0"])]
#[case::build_only(Contents::BuildsOnly, &["view", "my-pkg/1.0.0"])]
#[case::build_only_flag(Contents::BuildsOnly, &["view", "--recipe", "my-pkg/1.0.0"])]
#[case::json(Contents::RecipeAndBuilds, &["view", "--format", "json", "my-pkg/1.0.0"])]
#[case::json_recipe(Contents::RecipeAndBuilds, &["view", "--format", "json", "--recipe", "my-pkg/1.0.0"])]
#[case::yaml(Contents::RecipeAndBuilds, &["view", "--format", "yaml", "my-pkg/1.0.0"])]
#[case::name_only(Contents::RecipeAndBuilds, &["view", "my-pkg"])]
#[case::explicit_build(Contents::RecipeAndBuilds, &["view", "my-pkg/1.0.0/BGSHW3CN"])]
#[case::explicit_build_flag(Contents::RecipeAndBuilds, &["view", "--recipe", "my-pkg/1.0.0/BGSHW3CN"])]
#[tokio::test]
#[serial_test::serial(spfs)]
async fn view_version_succeeds(#[case] contents: Contents, #[case] args: &[&str]) {
    let mut rt = spfs_runtime().await;
    let _repo = setup_repo(&mut rt, contents).await;

    let mut opt = Opt::try_parse_from(args).unwrap();
    assert_eq!(opt.view.run().await.unwrap(), 0);
}

#[rstest]
#[tokio::test]
#[serial_test::serial(spfs)]
async fn view_missing_version_lists_available_versions() {
    let mut rt = spfs_runtime().await;
    let _repo = setup_repo(&mut rt, Contents::RecipeAndBuilds).await;

    let mut opt = Opt::try_parse_from(["view", "my-pkg/9.9.9"]).unwrap();
    // Existing behavior: lists the available versions and exits 0.
    assert_eq!(opt.view.run().await.unwrap(), 0);
}

/// Run the command and return what it wrote for the spec/recipe, as json
async fn run_capture_json(args: &[&str]) -> serde_json::Value {
    let mut opt = Opt::try_parse_from(args).unwrap();
    let buf = Arc::new(Mutex::new(Vec::new()));
    opt.view.spec_output = Some(Arc::clone(&buf));
    assert_eq!(opt.view.run().await.unwrap(), 0);
    let bytes = buf.lock().unwrap().clone();
    serde_json::from_slice(&bytes).expect("output should be a single json document")
}

#[rstest]
#[case::default_shows_first_build(&["view", "--format", "json", "my-pkg/1.0.0"], true)]
#[case::name_only_shows_first_build(&["view", "--format", "json", "my-pkg"], true)]
#[case::recipe_flag_shows_recipe(&["view", "--format", "json", "--recipe", "my-pkg/1.0.0"], false)]
#[tokio::test]
#[serial_test::serial(spfs)]
async fn view_output_is_build_or_recipe(#[case] args: &[&str], #[case] expect_build: bool) {
    let mut rt = spfs_runtime().await;
    let _repo = setup_repo(&mut rt, Contents::RecipeAndBuilds).await;

    let out = run_capture_json(args).await;
    if expect_build {
        assert_eq!(out["pkg"], "my-pkg/1.0.0/AAAAAAAA");
    } else {
        assert_eq!(out["pkg"], "my-pkg/1.0.0");
    }
}

#[rstest]
#[case::default(&["view", "--format", "json", "my-pkg/1.0.0"])]
#[case::recipe_flag(&["view", "--format", "json", "--recipe", "my-pkg/1.0.0"])]
#[tokio::test]
#[serial_test::serial(spfs)]
async fn view_output_falls_back_when_only_one_kind_exists(#[case] args: &[&str]) {
    // Recipe only: both modes output the recipe.
    let mut rt = spfs_runtime().await;
    let _repo = setup_repo(&mut rt, Contents::RecipeOnly).await;
    assert_eq!(run_capture_json(args).await["pkg"], "my-pkg/1.0.0");
}

#[rstest]
#[case::default(&["view", "--format", "json", "my-pkg/1.0.0"])]
#[case::recipe_flag(&["view", "--format", "json", "--recipe", "my-pkg/1.0.0"])]
#[tokio::test]
#[serial_test::serial(spfs)]
async fn view_output_falls_back_to_build_when_no_recipe(#[case] args: &[&str]) {
    // Build only (older repo): both modes output the build spec.
    let mut rt = spfs_runtime().await;
    let _repo = setup_repo(&mut rt, Contents::BuildsOnly).await;
    assert_eq!(run_capture_json(args).await["pkg"], "my-pkg/1.0.0/AAAAAAAA");
}
