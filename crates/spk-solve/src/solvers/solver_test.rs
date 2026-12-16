// Copyright (c) Contributors to the SPK project.
// SPDX-License-Identifier: Apache-2.0
// https://github.com/spkenv/spk

use std::sync::Arc;

use rstest::{fixture, rstest};
use spfs::encoding::EMPTY_DIGEST;
use spk_schema::foundation::fixtures::*;
use spk_schema::foundation::ident_component::Component;
use spk_schema::foundation::{build_ident, opt_name, version_ident};
use spk_schema::ident::{
    InitialRawRequest,
    PinnedRequest,
    PkgRequest,
    RangeIdent,
    RequestedBy,
    VarRequest,
    parse_ident_range,
};
use spk_schema::ident_build::{Build, BuildId};
use spk_schema::name::OptName;
use spk_schema::prelude::*;
use spk_schema::{OptionValues, recipe, v0};
use spk_solve_macros::{
    make_build,
    make_build_and_components,
    make_package,
    make_repo,
    pinned_request,
};
use spk_solve_solution::PackageSource;
use spk_storage::RepositoryHandle;
use spk_storage::fixtures::*;
use tap::prelude::*;

use crate::io::DecisionFormatterBuilder;
use crate::solver::{SolverExt, SolverImpl, SolverMut};
use crate::solvers::step::{ErrorDetails, ErrorFreq};
use crate::{Error, ResolvoSolver, Result, Solution, StepSolver, option_map, spec};

#[fixture]
fn solver() -> StepSolver {
    StepSolver::default()
}

// Helper for indexed test cases
async fn wrap_repo_for_test(repo: RepositoryHandle, use_index: bool) -> RepositoryHandle {
    if use_index {
        let mut ir = match spk_storage::IndexedRepository::generate_from_repo(Arc::new(repo)).await
        {
            Ok(ir) => ir,
            Err(err) => {
                panic!(
                    "Unable to make IndexedRepository: Failed to generate an in-mem index from a repo: {err}"
                )
            }
        };
        ir.set_update_index_after_any_publish(true);
        ir.into()
    } else {
        repo
    }
}

/// Asserts that a package exists in the solution at a specific version,
/// or that the solution contains a specific set of packages by name.
///
/// Instead of a packages, version, this macro can also check the set
/// of resolved components, or the specific build of the package.
macro_rules! assert_resolved {
    ($solution:ident, $pkg:literal, $version:literal) => {
        assert_resolved!($solution, $pkg, version = $version, "wrong package version was resolved")
    };
    ($solution:ident, $pkg:literal, version = $version:expr) => {
        assert_resolved!($solution, $pkg, version = $version, "wrong package version was resolved")
    };
    ($solution:ident, $pkg:literal, $version:literal, $message:literal) => {
        assert_resolved!($solution, $pkg, version = $version, $message)
    };
    ($solution:ident, $pkg:literal, version = $version:expr, $message:literal) => {{
        let pkg = $solution
            .get($pkg)
            .expect("expected package to be in solution");
        assert_eq!(*pkg.spec.version(), $version, $message);
    }};

    ($solution:ident, $pkg:literal, build = $build:expr) => {
        assert_resolved!($solution, $pkg, build = $build, "wrong package build was resolved")
    };
    ($solution:ident, $pkg:literal, build = $build:expr, $message:literal) => {{
        let pkg = $solution
            .get($pkg)
            .expect("expected package to be in solution");
        assert_eq!(pkg.spec.ident().build(), &$build, $message);
    }};

    ($solution:ident, $pkg:literal, build =~ $build:pat) => {
        assert_resolved!($solution, $pkg, build =~ $build, "wrong package build was resolved")
    };
    ($solution:ident, $pkg:literal, build =~ $build:pat, $message:literal) => {{
        let pkg = $solution
            .get($pkg)
            .expect("expected package to be in solution");
        assert!(matches!(pkg.spec.ident().build(), $build), $message);
    }};

    ($solution:ident, $pkg:literal, components = [$($component:literal),+ $(,)?]) => {{
        let mut resolved = std::collections::HashSet::<String>::new();
        let pkg = $solution
            .get($pkg)
            .expect("expected package to be in solution");
        match &pkg.source {
            PackageSource::Repository{components, ..} => {
                resolved.extend(components.keys().map(ToString::to_string));
            }
            _ => panic!("expected pkg to have a repo source"),
        }
        let expected: std::collections::HashSet<_> = vec![
            $( $component.to_string() ),*
        ].into_iter().collect();
        assert_eq!(resolved, expected, "wrong set of components were resolved");
    }};

    ($solution:ident, [$($pkg:literal),+ $(,)?]) => {{
        use $crate::Named;
        let names: std::collections::HashSet<_> = $solution
            .items()
            .into_iter()
            .map(|s| s.spec.name().to_string())
            .collect();
        let expected: std::collections::HashSet<_> = vec![
            $( $pkg.to_string() ),*
        ].into_iter().collect();
        assert_eq!(names, expected, "wrong set of packages was resolved");
    }};
}

/// Asserts that a package does not exist in the solution at any version.
macro_rules! assert_not_resolved {
    ($solution:ident, $pkg:literal) => {{
        let pkg = $solution.get($pkg);
        assert!(pkg.is_none());
    }};
}

/// Runs the given solver, printing the output with reasonable output settings
/// for unit test debugging and inspection.
pub(crate) async fn run_and_print_resolve_for_tests(solver: &mut SolverImpl) -> Result<Solution> {
    match solver {
        SolverImpl::Step(solver) => {
            let formatter = DecisionFormatterBuilder::default()
                .with_verbosity(100)
                .build();

            let (solution, _) = formatter.run_and_print_resolve(solver).await?;
            Ok(solution)
        }

        SolverImpl::Resolvo(solver) => solver.solve().await,
    }
}

/// Runs the given solver, logging the output with reasonable output settings
/// for unit test debugging and inspection.
async fn run_and_log_resolve_for_tests(solver: &mut SolverImpl) -> Result<Solution> {
    match solver {
        SolverImpl::Step(solver) => {
            let formatter = DecisionFormatterBuilder::default()
                .with_verbosity(100)
                .build();

            let (solution, _) = formatter.run_and_log_resolve(solver).await?;
            Ok(solution)
        }
        SolverImpl::Resolvo(solver) => solver.solve().await,
    }
}

pub(crate) fn step_solver() -> SolverImpl {
    SolverImpl::Step(StepSolver::default())
}

pub(crate) fn resolvo_solver() -> SolverImpl {
    SolverImpl::Resolvo(ResolvoSolver::default())
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_no_requests(#[case] mut solver: SolverImpl) {
    solver.solve().await.unwrap();
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_package_with_no_recipe(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
    random_build_id: BuildId,
) {
    let repo = RepositoryHandle::new_mem();

    let options = option_map! {};
    let spec = v0::PackageSpec::new(build_ident!(format!("my-pkg/1.0.0/{random_build_id}")));

    // publish package without publishing spec
    let components = vec![
        (Component::Run, EMPTY_DIGEST.into()),
        (Component::Build, EMPTY_DIGEST.into()),
    ]
    .into_iter()
    .collect();
    repo.publish_package(&spec.into(), &components)
        .await
        .unwrap();
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.update_options(options);
    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("my-pkg"));

    // Test
    let res = run_and_print_resolve_for_tests(&mut solver).await;
    assert!(
        res.is_ok(),
        "'{res:?}' should be an Ok(_) solution not an error.')"
    );
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_package_with_no_recipe_and_impossible_initial_checks(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
    random_build_id: BuildId,
) {
    init_logging();
    let repo = RepositoryHandle::new_mem();

    let options = option_map! {};
    let spec = spec!({ "pkg": format!("my-pkg/1.0.0/{random_build_id}") });

    // publish package without publishing spec
    let components = vec![(Component::Run, EMPTY_DIGEST.into())]
        .into_iter()
        .collect();
    repo.publish_package(&spec, &components).await.unwrap();
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.update_options(options);
    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("my-pkg"));
    if let SolverImpl::Step(ref mut solver) = solver {
        solver.set_initial_request_impossible_checks(true);
    }

    // Test
    let res = run_and_print_resolve_for_tests(&mut solver).await;
    match res {
        Ok(_) => {
            // Success because the initial checks for impossible
            // requests pass and this allows the solver to run and
            // find a solution.
        }
        Err(err) => panic!("expected an Ok(_) solution, got: {err}"),
    }
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_package_with_no_recipe_from_cmd_line(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    let repo = RepositoryHandle::new_mem();

    let spec = spec!({"pkg": "my-pkg/1.0.0/4OYMIQUY"});

    // publish package without publishing recipe
    let components = vec![
        (Component::Run, EMPTY_DIGEST.into()),
        (Component::Build, EMPTY_DIGEST.into()),
    ]
    .into_iter()
    .collect();
    repo.publish_package(&spec, &components).await.unwrap();
    let repo = Arc::new(wrap_repo_for_test(repo, use_index).await);

    solver.add_repository(repo.clone());
    // Create this one as requested by the command line, rather than the tests
    let req = PinnedRequest::Pkg(PkgRequest::new(
        parse_ident_range("my-pkg").unwrap(),
        RequestedBy::CommandLineRequest(InitialRawRequest("my-pkg".to_string())),
    ));
    solver.add_request(req.into());

    // Test
    let res = run_and_print_resolve_for_tests(&mut solver).await;
    assert!(
        res.is_ok(),
        "'{res:?}' should be an Ok(_) solution not an error.')"
    );
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_package_with_no_recipe_from_cmd_line_and_impossible_initial_checks(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    init_logging();
    let repo = RepositoryHandle::new_mem();
    let repo = wrap_repo_for_test(repo, use_index).await;

    let spec = spec!({"pkg": "my-pkg/1.0.0/4OYMIQUY"});

    // publish package without publishing recipe
    let components = vec![(Component::Run, EMPTY_DIGEST.into())]
        .into_iter()
        .collect();
    repo.publish_package(&spec, &components).await.unwrap();

    solver.add_repository(Arc::new(repo));
    // Create this one as requested by the command line, rather than the tests
    let req = PinnedRequest::Pkg(PkgRequest::new(
        parse_ident_range("my-pkg").unwrap(),
        RequestedBy::CommandLineRequest(InitialRawRequest("my-pkg".to_string())),
    ));
    solver.add_request(req.into());
    if let SolverImpl::Step(ref mut solver) = solver {
        solver.set_initial_request_impossible_checks(true);
    }

    // Test
    let res = run_and_print_resolve_for_tests(&mut solver).await;

    // The impossible request initial checks will succeed because
    // because the initial request is turned into my-pkg:run, which
    // will pass validation
    assert!(
        res.is_ok(),
        "'{res:?}' should be an Ok(_) solution not an error.')",
    );
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_single_package_no_deps(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    let options = option_map! {};
    let repo = make_repo!([{"pkg": "my-pkg/1.0.0"}], options=options.clone());
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.update_options(options);
    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("my-pkg"));

    let packages = run_and_print_resolve_for_tests(&mut solver).await.unwrap();
    assert_eq!(packages.len(), 1, "expected one resolved package");
    let resolved = packages.get("my-pkg").unwrap();
    assert_eq!(&resolved.spec.version().to_string(), "1.0.0");
    assert_ne!(resolved.spec.ident().build(), &Build::Source);
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_solution_preserves_solver_options(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // Options given to the solver must survive into the solution, because
    // that is what `Solution::to_environment` turns into the `SPK_OPT_*`
    // variables that build and test scripts read. A package that declares the
    // same option as a strong-inheritance var also contributes a namespaced
    // copy of it, which must not displace the un-namespaced one.
    let options = option_map! {"abi" => "cp39"};
    let repo = make_repo!(
        [
            {
                "pkg": "my-pkg/1.0.0",
                "build": {
                    "options": [
                        {
                            "var": "abi",
                            "default": "cp39",
                            "inheritance": "Strong",
                            "description": "The ABI flavor to use.",
                        },
                    ],
                },
            },
        ],
        options = options.clone()
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.update_options(options);
    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("my-pkg"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    assert_eq!(
        solution.options().get(opt_name!("abi")).map(String::as_str),
        Some("cp39"),
        "solver options must be preserved in the solution"
    );

    let env = solution.to_environment::<std::collections::HashMap<String, String>>(None);
    assert_eq!(
        env.get("SPK_OPT_abi").map(String::as_str),
        Some("cp39"),
        "solver options must reach the environment as SPK_OPT_*"
    );
    assert_eq!(
        env.get("SPK_PKG_my_pkg_OPT_abi").map(String::as_str),
        Some("cp39"),
        "strong inheritance vars must also reach the environment namespaced"
    );
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_single_package_simple_deps(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    let options = option_map! {};
    let repo = make_repo!(
        [
            {"pkg": "pkg-a/0.9.0"},
            {"pkg": "pkg-a/1.0.0"},
            {"pkg": "pkg-a/1.2.0"},
            {"pkg": "pkg-a/1.2.1"},
            {"pkg": "pkg-a/2.0.0"},
            {"pkg": "pkg-b/1.0.0", "install": {"requirements": [{"pkg": "pkg-a/2.0"}]}},
            {"pkg": "pkg-b/1.1.0", "install": {"requirements": [{"pkg": "pkg-a/1.2"}]}},
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.update_options(options);
    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("pkg-b/1.1"));

    let packages = run_and_print_resolve_for_tests(&mut solver).await.unwrap();
    assert_eq!(packages.len(), 2, "expected two resolved packages");
    assert_resolved!(packages, "pkg-a", "1.2.1");
    assert_resolved!(packages, "pkg-b", "1.1.0");
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_dependency_abi_compat(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    let options = option_map! {};
    let repo = make_repo!(
        [
            {
                "pkg": "pkg-b/1.1.0",
                "install": {"requirements": [{"pkg": "pkg-a/1.1.0"}]},
            },
            {"pkg": "pkg-a/2.1.1", "compat": "x.a.b"},
            {"pkg": "pkg-a/1.2.1", "compat": "x.a.b"},
            {"pkg": "pkg-a/1.1.1", "compat": "x.a.b"},
            {"pkg": "pkg-a/1.1.0", "compat": "x.a.b"},
            {"pkg": "pkg-a/1.0.0", "compat": "x.a.b"},
            {"pkg": "pkg-a/0.9.0", "compat": "x.a.b"},
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.update_options(options);
    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("pkg-b/1.1"));

    let packages = run_and_print_resolve_for_tests(&mut solver).await.unwrap();
    assert_eq!(packages.len(), 2, "expected two resolved packages");
    assert_resolved!(packages, "pkg-a", "1.1.1");
    assert_resolved!(packages, "pkg-b", "1.1.0");
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_dependency_incompatible(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test what happens when a dependency is added which is incompatible
    // with an existing request in the stack
    let repo = make_repo!(
        [
            {"pkg": "maya/2019.0.0"},
            {"pkg": "maya/2020.0.0"},
            {
                "pkg": "my-plugin/1.0.0",
                "install": {"requirements": [{"pkg": "maya/2020"}]},
            },
        ]
    );
    let repo = Arc::new(wrap_repo_for_test(repo, use_index).await);

    solver.add_repository(repo.clone());
    solver.add_request(pinned_request!("my-plugin/1"));
    // this one is incompatible with requirements of my-plugin but the solver doesn't know it yet
    solver.add_request(pinned_request!("maya/2019"));

    let res = run_and_print_resolve_for_tests(&mut solver).await;

    assert!(res.is_err());
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_dependency_incompatible_stepback(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test what happens when a dependency is added which is incompatible
    // with an existing request in the stack - in this case we want the solver
    // to successfully step back into an older package version with
    // better dependencies
    let repo = make_repo!(
        [
            {"pkg": "maya/2019"},
            {"pkg": "maya/2020"},
            {
                "pkg": "my-plugin/1.1.0",
                "install": {"requirements": [{"pkg": "maya/2020"}]},
            },
            {
                "pkg": "my-plugin/1.0.0",
                "install": {"requirements": [{"pkg": "maya/2019"}]},
            },
        ]
    );
    let repo = Arc::new(wrap_repo_for_test(repo, use_index).await);

    solver.add_repository(repo.clone());
    solver.add_request(pinned_request!("my-plugin/1"));
    // this one is incompatible with requirements of my-plugin/1.1.0 but not my-plugin/1.0
    solver.add_request(pinned_request!("maya/2019"));

    let packages = run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    assert_resolved!(packages, "my-plugin", "1.0.0");
    assert_resolved!(packages, "maya", "2019.0.0");
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_dependency_already_satisfied(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test what happens when a dependency is added which represents
    // a package which has already been resolved
    // - and the resolved version satisfies the request

    let repo = make_repo!(
        [
            {
                "pkg": "pkg-top/1.0.0",
                // should resolve dep_1 as 1.0.0
                "install": {
                    "requirements": [{"pkg": "dep-1/~1.0.0"}, {"pkg": "dep-2/1"}]
                },
            },
            {"pkg": "dep-1/1.1.0"},
            {"pkg": "dep-1/1.0.0"},
            // when dep_2 gets resolved, it will re-request this but it has already resolved
            {"pkg": "dep-2/1.0.0", "install": {"requirements": [{"pkg": "dep-1/1"}]}},
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("pkg-top"));

    let packages = run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    assert_resolved!(packages, ["pkg-top", "dep-1", "dep-2"]);
    assert_resolved!(packages, "dep-1", "1.0.0");
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_dependency_already_satisfied_conflicting_components(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // like test_solver_dependency_already_satisfied but with conflicting components

    let repo = make_repo!(
        [
            {
                "pkg": "pkg-top/1.0.0",
                "install": {
                    "requirements": [{"pkg": "dep-1:comp1/~1.0.0"}, {"pkg": "dep-2/1"}]
                },
            },
            {
                "pkg": "dep-1/1.0.0",
                "install": {
                    "components": [
                        {"name": "comp1", "embedded_packages": ["em-1/1.0.0"]},
                        {"name": "comp2", "embedded_packages": ["em-1/2.0.0"]},
                    ],
                    "embedded": [
                        {"pkg": "em-1/1.0.0"},
                        {"pkg": "em-1/2.0.0"},
                    ],
                },
            },
            // when dep_2 gets resolved, it will re-request this but comp2 conflicts with comp1
            {"pkg": "dep-2/1.0.0", "install": {"requirements": [{"pkg": "dep-1:comp2/1"}]}},
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("pkg-top"));

    // XXX: This test provides coverage for the
    // "requires {}:{} which embeds {}" incompatibility check inside
    // PkgRequirementsValidator::validate_request_against_existing_state.
    // How can this test code verify that the solver is actually hitting
    // that code path?

    run_and_print_resolve_for_tests(&mut solver)
        .await
        .expect_err("solve should fail");
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_dependency_reopen_solvable(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test what happens when a dependency is added which represents
    // a package which has already been resolved
    // - and the resolved version does not satisfy the request
    //   - and a version exists for both (solvable)

    let repo = make_repo!(
        [
            {
                "pkg": "my-plugin/1.0.0",
                // should resolve maya as 2019.2 (favoring latest)
                "install": {
                    "requirements": [{"pkg": "maya/2019"}, {"pkg": "some-library/1"}]
                },
            },
            {"pkg": "maya/2019.2.0"},
            {"pkg": "maya/2019.0.0"},
            // when some-library gets resolved, it will enforce an older version
            // of the existing resolve, which is still valid for all requests
            {
                "pkg": "some-library/1.0.0",
                "install": {"requirements": [{"pkg": "maya/~2019.0.0"}]},
            },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("my-plugin"));

    let packages = run_and_print_resolve_for_tests(&mut solver).await.unwrap();
    assert_resolved!(packages, ["my-plugin", "some-library", "maya"]);
    assert_resolved!(packages, "maya", "2019.0.0");
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_dependency_reiterate(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test what happens when a package iterator must be run through twice
    // - walking back up the solve graph should reset the iterator to where it was

    let repo = make_repo!(
        [
            {
                "pkg": "my-plugin/1.0.0",
                "install": {"requirements": [{"pkg": "some-library/1"}]},
            },
            {"pkg": "maya/2019.2.0"},
            {"pkg": "maya/2019.0.0"},
            // asking for a maya version that doesn't exist will run out the iterator
            {
                "pkg": "some-library/1.0.0",
                "install": {"requirements": [{"pkg": "maya/~2018.0.0"}]},
            },
            // the second attempt at some-library will find maya 2019 properly
            {
                "pkg": "some-library/1.0.0",
                "install": {"requirements": [{"pkg": "maya/~2019.0.0"}]},
            },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("my-plugin"));

    let packages = run_and_print_resolve_for_tests(&mut solver).await.unwrap();
    assert_resolved!(packages, ["my-plugin", "some-library", "maya"]);
    assert_resolved!(packages, "maya", "2019.0.0");
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_dependency_reopen_unsolvable(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test what happens when a dependency is added which represents
    // a package which has already been resolved
    // - and the resolved version does not satisfy the request
    //   - and a version does not exist for both (unsolvable)

    let repo = make_repo!(
        [
            {
                "pkg": "pkg-top/1.0.0",
                // must resolve dep_1 as 1.1.0 (favoring latest)
                "install": {"requirements": [{"pkg": "dep-1/1.1"}, {"pkg": "dep-2/1"}]},
            },
            {"pkg": "dep-1/1.1.0"},
            {"pkg": "dep-1/1.0.0"},
            // when dep_2 gets resolved, it will enforce an older version
            // of the existing resolve, which is in conflict with the original
            {
                "pkg": "dep-2/1.0.0",
                "install": {"requirements": [{"pkg": "dep-1/~1.0.0"}]},
            },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("pkg-top"));

    let result = run_and_print_resolve_for_tests(&mut solver).await;
    assert!(result.is_err());
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_pre_release_config(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    let repo = make_repo!(
        [
            {"pkg": "my-pkg/0.9.0"},
            {"pkg": "my-pkg/1.0.0-pre.0"},
            {"pkg": "my-pkg/1.0.0-pre.1"},
            {"pkg": "my-pkg/1.0.0-pre.2"},
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;
    let repo = Arc::new(repo);

    solver.add_repository(repo.clone());
    solver.add_request(pinned_request!("my-pkg"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();
    assert_resolved!(
        solution,
        "my-pkg",
        "0.9.0",
        "should not resolve pre-release by default"
    );

    solver.reset();
    solver.add_repository(repo);
    solver.add_request(pinned_request!({"pkg": "my-pkg", "prereleasePolicy": "IncludeAll"}));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();
    assert_resolved!(solution, "my-pkg", "1.0.0-pre.2");
}

/// Test that the solver can resolve a pre-release version of a package along
/// with a package that requires it, when the pre-release version is requested
#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_pre_release_config_with_requirements(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    let repo = make_repo!(
        [
            {"pkg": "my-pkg/1.0.0-pre.2"},
            // another package that requires my-pkg; it does not have an
            // explicit prereleasePolicy
            {
                "pkg": "my-tool/1.0.0",
                "install": {"requirements": [{"pkg": "my-pkg"}]},
            },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;
    let repo = Arc::new(repo);

    solver.add_repository(repo);
    solver.add_request(
        pinned_request!({"pkg": "my-pkg/=1.0.0-pre.2", "prereleasePolicy": "IncludeAll"}),
    );
    solver.add_request(pinned_request!("my-tool"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();
    assert_resolved!(solution, "my-pkg", "1.0.0-pre.2");
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_constraint_only(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test what happens when a dependency is marked as a constraint/optional
    // and no other request is added
    // - the constraint is noted
    // - the package does not get resolved into the final env

    let repo = make_repo!(
        [
            {
                "pkg": "vnp3/2.0.0",
                "install": {
                    "requirements": [
                        {"pkg": "python/3.7", "include": "IfAlreadyPresent"}
                    ]
                },
            }
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("vnp3"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();
    assert!(solution.get("python").is_none());
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_constraint_and_request(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test what happens when a dependency is marked as a constraint/optional
    // and also requested by another package
    // - the constraint is noted
    // - the constraint is merged with the request

    let repo = make_repo!(
        [
            {
                "pkg": "vnp3/2.0.0",
                "install": {
                    "requirements": [
                        {"pkg": "python/=3.7.3", "include": "IfAlreadyPresent"}
                    ]
                },
            },
            {
                "pkg": "my-tool/1.2.0",
                "install": {"requirements": [{"pkg": "vnp3"}, {"pkg": "python/3.7"}]},
            },
            {"pkg": "python/3.7.3"},
            {"pkg": "python/3.8.1"},
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("my-tool"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    assert_resolved!(solution, "python", "3.7.3");
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_option_compatibility(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
    #[values("~2.0", "~2.7", "~2.7.5", "2,<3", "2.7,<3", "3", "3.7", "3.7.3")] pyver: &str,
) {
    // test what happens when an option is given in the solver
    // - the options for each build are checked
    // - the resolved build must have used the option

    let spec = recipe!(
        {
            "pkg": "vnp3/2.0.0",
            "build": {
                // The 'by_distance' build sorting method relied on this for the
                // tests to pass:
                // favor 2.7, otherwise an option of python=2 doesn't actually
                // exclude python 3 from being resolved
                "options": [{"pkg": "python/~2.7"}],
                "variants": [{"python": "3.7"}, {"python": "2.7"}],
            },
        }
    );
    let py27 = make_build!({"pkg": "python/2.7.5"});
    let py26 = make_build!({"pkg": "python/2.6"});
    let py371 = make_build!({"pkg": "python/3.7.1"});
    let py37 = make_build!({"pkg": "python/3.7.3"});

    // Is it cheating to also specify the python version as an option? This
    // is needed so these four builds receive unique build digests.
    let for_py27 = make_build!(spec, [py27], { "python" => "2.7.5" });
    let for_py26 = make_build!(spec, [py26], { "python" => "2.6" });
    let for_py371 = make_build!(spec, [py371], { "python" => "3.7.1" });
    let for_py37 = make_build!(spec, [py37], { "python" => "3.7.3" });
    let repo = make_repo!([for_py27, for_py26, for_py37, for_py371]);
    repo.publish_recipe(&spec).await.unwrap();

    let repo = wrap_repo_for_test(repo, use_index).await;
    let repo = Arc::new(repo);

    // The 'by_build_option_values' build sorting method does not use
    // the variants or recipe's default options. It sorts the
    // builds by putting the ones with the highest numbered build
    // options (dependencies) first. The '~'s and ',<3's have been
    // added to some of the version ranges below force the solver to
    // work through the ordered builds until it finds an appropriate
    // 2.x.y values to both solve and pass the test.
    solver.reset();
    solver.add_repository(repo.clone());
    solver.add_request(pinned_request!("vnp3"));
    solver.add_request(
        VarRequest {
            var: opt_name!("python").to_owned(),
            value: pyver.into(),
            description: None,
        }
        .into(),
    );

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    let resolved = solution.get("vnp3").unwrap();
    let value = resolved
        .spec
        .option_values()
        .remove(opt_name!("python"))
        .unwrap();

    // Check the first digit component of the pyver value
    let expected = if pyver.starts_with('~') {
        format!("~{}", pyver.chars().nth(1).unwrap()).to_string()
    } else {
        format!("~{}", pyver.chars().next().unwrap()).to_string()
    };
    assert!(
        value.starts_with(&expected),
        "{value} should start with {expected} to be valid for {pyver}"
    );
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_option_injection(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test the options that are defined when a package is resolved
    // - options are namespaced and added to the environment
    init_logging();
    let spec = recipe!(
        {
            "pkg": "vnp3/2.0.0",
            "build": {
                "auto_host_vars": "None",
                "options": [
                    {"pkg": "python"},
                    {"var": "python.abi/cp27mu"},
                    {"var": "debug/on"},
                    {"var": "special"},
                ],
            },
        }
    );
    let pybuild = make_build!(
        {
            "pkg": "python/2.7.5",
            "build": {"options": [{"var": "abi/cp27mu"}]},
        }
    );
    let build = make_build!(spec, [pybuild]);
    let repo = make_repo!([build]);
    repo.publish_recipe(&spec).await.unwrap();
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("vnp3"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    let mut opts = solution.options().clone();
    assert_eq!(opts.remove(opt_name!("vnp3")), Some("~2.0.0".to_string()));
    assert_eq!(
        opts.remove(opt_name!("vnp3.python")),
        Some("~2.7.5".to_string())
    );
    assert_eq!(opts.remove(opt_name!("vnp3.debug")), Some("on".to_string()));
    assert_eq!(
        opts.remove(opt_name!("python.abi")),
        Some("cp27mu".to_string())
    );
    assert!(
        !opts.contains_key(opt_name!("vnp3.special")),
        "should not define empty values"
    );
    assert_eq!(opts.len(), 0, "expected no more options, got {opts}");
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_build_from_source(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    init_logging();
    // test when no appropriate build exists but the source is available
    // - the build is skipped
    // - the source package is checked for current options
    // - a new build is created
    // - the local package is used in the resolve

    let repo = make_repo!(
        [
            {
                "pkg": "my-tool/1.2.0/src",
            },
            {
                "pkg": "my-tool/1.2.0",
                "build": {"options": [{"var": "debug"}], "script": "echo BUILD"},
            },
        ],
        options={"debug" => "off"}
    );
    let repo = wrap_repo_for_test(repo, use_index).await;
    let repo = Arc::new(repo);

    solver.add_repository(repo.clone());
    solver.set_binary_only(false);
    // the new option value should disqualify the existing build
    // but a new one should be generated for this set of options
    solver.add_request(pinned_request!({"var": "debug/on"}));
    solver.add_request(pinned_request!("my-tool"));

    let solution = run_and_print_resolve_for_tests(&mut solver)
        .await
        .tap_err(|e| eprintln!("{e}"))
        .unwrap();

    let resolved = solution.get("my-tool").unwrap();
    assert!(
        resolved.is_source_build(),
        "Should set unbuilt spec as source: {}",
        resolved.spec.ident()
    );

    solver.reset();
    solver.add_repository(repo);
    solver.add_request(pinned_request!({"var": "debug/on"}));
    solver.add_request(pinned_request!("my-tool"));
    solver.set_binary_only(true);
    // Should fail when binary-only is specified

    let res = run_and_print_resolve_for_tests(&mut solver).await;

    assert!(res.is_err());
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_build_from_source_unsolvable(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    let log = init_logging();

    // test when no appropriate build exists but the source is available
    // - if the requested pkg cannot resolve a build environment
    // - this is flagged by the solver as impossible

    let gcc48 = make_build!({"pkg": "gcc/4.8"});
    let recipe = spk_schema::recipe!({
        "pkg": "my-tool/1.2.0",
        "build": {"options": [{"pkg": "gcc"}], "script": "echo BUILD"},
    });
    let build_with_48 = make_build!(recipe, [gcc48]);
    let repo = make_repo!(
        [
            gcc48,
            build_with_48,
            {
                "pkg": "my-tool/1.2.0/src",
                "build": {"options": [{"pkg": "gcc"}], "script": "echo BUILD"},
            },
        ],
        options={"gcc"=>"4.8"}
    );
    // the macro adds a recipe for the source package, but we want
    // to have the actual recipe that can generate a valid build with
    // more than just a src component
    // TODO: why is this the case, can we avoid this in the macro?
    repo.remove_recipe(recipe.ident()).await.ok();
    repo.publish_recipe(&recipe).await.unwrap();
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    solver.set_binary_only(false);
    // the new option value should disqualify the existing build
    // and there is no 6.3 that can be resolved for this request
    solver.add_request(pinned_request!({"var": "gcc/6.3"}));
    solver.add_request(pinned_request!("my-tool:run"));

    let res = run_and_log_resolve_for_tests(&mut solver).await;

    assert!(res.is_err(), "should fail to resolve");

    // This additional assert is specific to the output of the step solver.
    // XXX The log isn't cleared between test cases, so this code would
    // sometimes pass while testing the resolvo solver. There is no obvious way
    // to clear the log.
    if let SolverImpl::Step(_) = solver {
        let log = log.lock();
        let event = log.all_events().find(|e| {
            let Some(msg) = e.message() else {
                return false;
            };
            let msg = strip_ansi_escapes::strip(msg);
            let msg = String::from_utf8_lossy(&msg);
            msg.ends_with(
                "TRY my-tool/1.2.0/src - cannot resolve build env for source build: Failed to resolve: there is no solution for these requests using the available packages",
            )
        });
        assert!(
            event.is_some(),
            "should block because of failed build env resolve"
        );
    }
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_build_from_source_dependency(#[case] mut solver: SolverImpl) {
    // test when no appropriate build exists but the source is available
    // - the existing build is skipped
    // - the source package is checked for current options
    // - a new build is created of the dependent
    // - the local package is used in the resolve

    // build the package against py 3.6 but we are explicitly not
    // going to publish/include the python3.6 build in the repository
    // which will make this build impossible to satisfy, which should
    // force the solver to build from source
    let python36 = make_build!({"pkg": "python/3.6.3", "compat": "x.a.b"});
    let build_with_py36 = make_build!(
        {
            "pkg": "my-tool/1.2.0",
            "build": {"options": [{"pkg": "python"}]},
            "install": {"requirements": [{"pkg": "python/3.6.3"}]},
        },
        [python36]
    );

    let repo = make_repo!(
        [
            // the source package needs to exist for the build to be possible
            {
                "pkg": "my-tool/1.2.0/src",
            },
            // one existing build exists that used python 3.6.3
            build_with_py36,
            // only python 3.7 exists, which is api compatible, but not abi
            {"pkg": "python/3.7.3", "compat": "x.a.b"},
        ]
    );
    // the actual recipe pins from the build env and so can satisfy
    // building against the newer build of python
    let recipe = recipe!({
        "pkg": "my-tool/1.2.0",
        "build": {"options": [{"pkg": "python"}]},
        "install": {
            "requirements": [{"pkg": "python", "fromBuildEnv": "x.x.x"}]
        },
    });
    repo.force_publish_recipe(&recipe).await.unwrap();

    // as above, the solver should not be able to get py 3.6 as a
    // dependency and so should propose a source build instead
    solver.add_repository(Arc::new(repo));
    solver.set_binary_only(false);
    solver.add_request(pinned_request!("my-tool"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    assert!(
        solution.get("my-tool").unwrap().is_source_build(),
        "should want to build"
    );
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_build_from_source_dependency_but_hit_loop(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test when no appropriate build exists but the source is available
    // - the existing build is skipped
    // - the source package is checked for current options
    // - a new build is created of the dependent
    // - in the process solving for the new build to make it from source
    //   a dependency loop is hit
    let python36 = make_build!({"pkg": "python/3.6.3", "compat": "x.a.b"});
    let my_tool = make_build!({"pkg": "my-tool/99.99.99", "compat": "x.a.b"});
    let build_with_py36 = make_build!(
        {
            "pkg": "my-tool/1.2.0",
            "build": {"options": [{"pkg": "python"}, {"pkg":"my-tool/99.99.99"}]},
            "install": {"requirements": [{"pkg": "python/3.6.3"}]},
        },
        [python36, my_tool]
    );

    let repo = make_repo!(
        [
            // the source package needs to exist for the build to be possible
            {
                "pkg": "my-tool/1.2.0/src",
            },
            // one existing build exists that used python 3.6.3
            build_with_py36,
            // only python 3.7 exists, which is api compatible, but not abi
            {"pkg": "python/3.7.3", "compat": "x.a.b"},
        ]
    );

    // the recipe needs a version of itself that does not exist in the
    // repo. this creates a short dependency loop that will prevent
    // building from source by a sub-solver inside the resolve
    let recipe = recipe!({
        "pkg": "my-tool/1.2.0",
        "build": {"options": [{"pkg": "python"}, {"pkg": "my-tool/99.99.99"}]},
        "install": {
            "requirements": [{"pkg": "python", "fromBuildEnv": "x.x.x"}]
        },
    });
    repo.force_publish_recipe(&recipe).await.unwrap();
    let repo = wrap_repo_for_test(repo, use_index).await;

    // the new option value should disqualify the existing build
    // but a new one should be generated for this set of options
    solver.update_options(option_map! {"debug" => "on"});
    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("my-tool/1.2.0"));
    solver.set_binary_only(false);

    let res = run_and_log_resolve_for_tests(&mut solver).await;

    assert!(
        res.is_err(),
        "should fail to resolve because there is no solution for the request"
    );
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_deprecated_build(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    let deprecated = make_build!({"pkg": "my-pkg/1.0.0", "deprecated": true});
    let deprecated_build = deprecated.ident().clone();
    let repo = make_repo!([
        {"pkg": "my-pkg/0.9.0"},
        {"pkg": "my-pkg/1.0.0"},
        deprecated,
    ]);
    let repo = wrap_repo_for_test(repo, use_index).await;
    let repo = Arc::new(repo);

    solver.add_repository(repo.clone());
    solver.add_request(pinned_request!("my-pkg"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();
    assert_resolved!(
        solution,
        "my-pkg",
        "0.9.0",
        "should not resolve deprecated build by default"
    );

    solver.reset();
    solver.add_repository(repo);
    solver.add_request(
        PkgRequest::from_ident(
            deprecated_build.to_any_ident(),
            RequestedBy::SpkInternalTest,
        )
        .into(),
    );

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();
    assert_resolved!(
        solution,
        "my-pkg",
        "1.0.0",
        "should be able to resolve exact deprecated build"
    );
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_deprecated_version(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    let deprecated = make_build!({"pkg": "my-pkg/1.0.0", "deprecated": true});
    let repo = make_repo!(
        [{"pkg": "my-pkg/0.9.0"}, {"pkg": "my-pkg/1.0.0", "deprecated": true}, deprecated]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;
    let repo = Arc::new(repo);

    solver.add_repository(repo.clone());
    solver.add_request(pinned_request!("my-pkg"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();
    assert_resolved!(
        solution,
        "my-pkg",
        "0.9.0",
        "should not resolve build when version is deprecated by default"
    );

    solver.reset();
    solver.add_repository(repo);
    solver.add_request(
        PkgRequest::new(
            RangeIdent::equals(&deprecated.ident().to_any_ident(), []),
            RequestedBy::SpkInternalTest,
        )
        .into(),
    );

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();
    assert_resolved!(
        solution,
        "my-pkg",
        "1.0.0",
        "should be able to resolve exact build when version is deprecated"
    );
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_build_from_source_deprecated(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test when no appropriate build exists and the main package
    // has been deprecated, no source build should be allowed

    let repo = make_repo!(
        [
            {
                "pkg": "my-tool/1.2.0/src",
                "deprecated": false,
                "build": {"options": [{"var": "debug"}], "script": "echo BUILD"},
            },
            {
                "pkg": "my-tool/1.2.0",
                "deprecated": true,
                "build": {"options": [{"var": "debug"}], "script": "echo BUILD"},
            },
        ],
        options = {"debug" => "off"}
    );
    let spec = repo
        .read_recipe(&version_ident!("my-tool/1.2.0"))
        .await
        .unwrap();
    repo.force_publish_recipe(&spec).await.unwrap();
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    solver.set_binary_only(false);
    solver.add_request(pinned_request!({"var": "debug/on"}));
    solver.add_request(pinned_request!("my-tool"));

    let res = run_and_print_resolve_for_tests(&mut solver).await;
    match res {
        // step solver's error
        Err(Error::GraphError(ref graph_err))
            if matches!(&**graph_err, spk_solve_graph::Error::FailedToResolve(_)) => {}
        // resolvo solver's error
        Err(Error::FailedToResolve(_)) => {}
        Err(err) => {
            panic!("expected solver spk_solver_graph::Error::FailedToResolve, got: '{err:?}'")
        }
        _ => panic!("expected a solver error, got successful solution"),
    }
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_build_from_source_deprecated_and_impossible_initial_checks(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test when no appropriate build exists and the main package
    // has been deprecated, no source build should be allowed
    init_logging();
    let repo = make_repo!(
        [
            {
                "pkg": "my-tool/1.2.0/src",
                "deprecated": false,
                "build": {"options": [{"var": "debug"}], "script": "echo BUILD"},
            },
            {
                "pkg": "my-tool/1.2.0",
                "deprecated": true,
                "build": {"options": [{"var": "debug"}], "script": "echo BUILD"},
            },
        ],
        options = {"debug" => "off"}
    );
    let spec = repo
        .read_recipe(&version_ident!("my-tool/1.2.0"))
        .await
        .unwrap();
    repo.force_publish_recipe(&spec).await.unwrap();
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    solver.set_binary_only(false);
    solver.add_request(pinned_request!({"var": "debug/on"}));
    solver.add_request(pinned_request!("my-tool"));
    if let SolverImpl::Step(ref mut solver) = solver {
        solver.set_initial_request_impossible_checks(true);
    }

    let res = run_and_print_resolve_for_tests(&mut solver).await;
    match res {
        Err(Error::FailedToResolve(_)) => {
            // Success, but for the resolvo solver, which doesn't not
            // use initial request impossible checks, but should fail
            // to find a solution.
        }
        Err(Error::InitialRequestsContainImpossibleError(_)) => {
            // Success because the initial checks for impossible
            // requests fail to find a possible build because the
            // default :run component does not match the :src
            // component of the non-deprecated package
        }
        Err(err) => {
            panic!("expected different solver error, got: '{err:?}'")
        }
        _ => panic!("expected a solver error, got a successful solution"),
    }
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_embedded_package_adds_request(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test when there is an embedded package
    // - the embedded package is added to the solution
    // - the embedded package is also added as a request in the resolve

    let repo = make_repo!(
        [
            {
                "pkg": "maya/2019.2",
                "build": {"script": "echo BUILD"},
                "install": {"embedded": [{"pkg": "qt/5.12.6"}]},
            },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("maya"));

    let solution = run_and_print_resolve_for_tests(&mut solver)
        .await
        .tap_err(|e| eprintln!("{e}"))
        .unwrap();

    assert_resolved!(
        solution,
        "qt",
        build =~ Build::Embedded(_)
    );
    assert_resolved!(solution, "qt", "5.12.6");
    assert_resolved!(
        solution,
        "qt",
        build =~ Build::Embedded(_)
    );
}

/// An embedded package must be able to require its exact prerelease parent,
/// whether the embedding is implicit or assigned to a specific component.
#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_embedded_package_prerelease(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
    #[values(true, false)] explicit_component: bool,
    #[values("18.0.1-pre.1", "18.0.1")] parent_version: &str,
) {
    let components = if explicit_component {
        serde_json::json!([
            {"name": "build"},
            {"name": "run", "embedded_packages": ["usd:all"]},
        ])
    } else {
        serde_json::json!([])
    };
    let repo = make_repo!(
        [
            {
                "pkg": format!("nuke/{parent_version}"),
                "install": {
                    "components": components,
                    "embedded": [{"pkg": "usd/26.8.0.0"}],
                },
            },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!({
        "pkg": format!("nuke/={parent_version}"),
        "prereleasePolicy": "IncludeAll",
    }));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    assert_resolved!(solution, "nuke", version = parent_version);
    assert_resolved!(solution, "usd", "26.8.0.0");
    assert_resolved!(solution, "usd", build =~ Build::Embedded(_));
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_embedded_package_solvable(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test when there is an embedded package
    // - the embedded package is added to the solution
    // - the embedded package resolves existing requests
    // - the solution includes the embedded packages

    let repo = make_repo!(
        [
            {
                "pkg": "maya/2019.2",
                "build": {"script": "echo BUILD"},
                "install": {"embedded": [{"pkg": "qt/5.12.6"}]},
            },
            {
                "pkg": "qt/5.13.0",
                "build": {"script": "echo BUILD"},
            },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("qt"));
    solver.add_request(pinned_request!("maya"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    assert_resolved!(solution, "qt", "5.12.6");
    assert_resolved!(
        solution,
        "qt",
        build =~ Build::Embedded(_)
    );
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_embedded_parent_requests_need_backtracking(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // The higher qt stub comes from a different maya build than the only tool
    // stub. The step solver currently stops when those unresolved exact-build
    // parent requests are merged, instead of backtracking to the lower qt stub
    // from the compatible maya build.
    let repo = make_repo!(
        [
            {
                "pkg": "maya/1.0.0",
                "build": {
                    "options": [
                        {"var": "color/red"}
                    ]
                },
                "install": {"embedded": [{"pkg": "qt/2.0.0"}]},
            },
            {
                "pkg": "maya/1.0.0",
                "build": {
                    "options": [
                        {"var": "color/blue"}
                    ]
                },
                "install": {
                    "embedded": [
                        {"pkg": "qt/1.0.0"},
                        {"pkg": "tool/1.0.0"},
                    ]
                },
            },
            {
                "pkg": "plugin/1.0.0",
                "install": {
                    "requirements": [
                        {"pkg": "qt"},
                        {"pkg": "tool"},
                    ]
                },
            },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;
    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("plugin"));
    let solution = run_and_print_resolve_for_tests(&mut solver)
        .await
        .expect("solver should backtrack to the compatible embedded maya build");

    assert_resolved!(solution, "maya", "1.0.0");
    assert_resolved!(solution, "qt", "1.0.0");
    assert_resolved!(solution, "tool", "1.0.0");
    assert_resolved!(
        solution,
        "qt",
        build =~ Build::Embedded(_)
    );
    assert_resolved!(
        solution,
        "tool",
        build =~ Build::Embedded(_)
    );
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_backtracks_real_build_request_against_embedded_build(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    let real_pyside = make_build!({"pkg": "pyside/6.5.3+r.1"});
    let real_pyside_request = real_pyside.ident().to_string();
    let repo = make_repo!(
        [
            real_pyside,
            {
                "pkg": "consumer/2.0.0",
                "install": {
                    "requirements": [
                        {"pkg": real_pyside_request},
                    ]
                },
            },
            {
                "pkg": "consumer/1.0.0",
            },
            {
                "pkg": "qt-host/1.0.0",
                "install": {"embedded": [{"pkg": "pyside/6.5.3+r.1"}]},
            },
            {
                "pkg": "app/1.0.0",
                "install": {
                    "requirements": [
                        {"pkg": "consumer"},
                        {"pkg": "qt-host"},
                    ]
                },
            },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;
    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("app"));

    let solution = run_and_print_resolve_for_tests(&mut solver)
        .await
        .expect("solver should backtrack away from the exact real build request");

    assert_resolved!(solution, "app", "1.0.0");
    assert_resolved!(solution, "consumer", "1.0.0");
    assert_resolved!(solution, "qt-host", "1.0.0");
    assert_resolved!(solution, "pyside", "6.5.3+r.1");
    assert_resolved!(
        solution,
        "pyside",
        build =~ Build::Embedded(_)
    );
}

/// If the only option for a package request is an embedded package, the
/// solution must also contain the parent package.
#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_embedded_package_brings_parent(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    let repo = make_repo!(
        [
            {
                "pkg": "maya/2019.2",
                "build": {"script": "echo BUILD"},
                "install": {"embedded": [{"pkg": "qt/5.12.6"}]},
            },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    // Only requesting the embedded package here.
    solver.add_request(pinned_request!("qt"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    assert_resolved!(solution, "qt", "5.12.6");
    assert_resolved!(
        solution,
        "qt",
        build =~ Build::Embedded(_)
    );
    assert_resolved!(solution, "maya", "2019.2");
}

/// If a parent package contains a required var, the embedded stub should still
/// be able to solve with its parent.
#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_embedded_package_brings_parent_with_required_var(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    let repo = make_repo!(
        [
            {
                "pkg": "maya/2019.2",
                "build": {
                    "options": [
                        {
                            "var": "required_var/on",
                            "required": true,
                            "description": "demonstrate required var behavior"
                        },
                        {
                            "var": "required_var2/off",
                            "required": true,
                            "description": "two vars to test more than simple case"
                        }
                    ],
                    "script": "echo BUILD"
                },
                "install": {"embedded": [{"pkg": "qt/5.12.6"}]},
            },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    // Only requesting the embedded package here.
    solver.add_request(pinned_request!("qt"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    assert_resolved!(solution, "qt", "5.12.6");
    assert_resolved!(
        solution,
        "qt",
        build =~ Build::Embedded(_)
    );
    assert_resolved!(solution, "maya", "2019.2");
}

/// If a package declares an embedded package with a required var, the parent
/// should be able to satisfy a request for the embedded package.
#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_resolves_embedded_package_with_required_var(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    let repo = make_repo!(
        [
            {
                "pkg": "maya/2019.2",
                "build": {
                    "script": "echo BUILD"
                },
                "install": {
                    "embedded": [{
                        "pkg": "qt/5.12.6",
                        "build": {
                            "options": [
                                {
                                    "var": "required_var/on",
                                    "required": true,
                                    "description": "demonstrate required var behavior"
                                },
                                {
                                    "var": "required_var2/off",
                                    "required": true,
                                    "description": "two vars to test more than simple case"
                                }
                            ],
                        },
                    }
                ]},
            }
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("maya"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    assert_resolved!(solution, "qt", "5.12.6");
    assert_resolved!(
        solution,
        "qt",
        build =~ Build::Embedded(_)
    );
    assert_resolved!(solution, "maya", "2019.2");
}

/// A package with an embedded package can solve its src build
///
/// The src build should not depend on anything from the embedded package, in
/// particular not the src build of the embedded package.
#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn resolve_src_package_with_embedded_package(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    let repo = make_repo!(
        [
            {
                "pkg": "maya/2019.2/src",
                "build": {"script": "echo SRC"},
                // as of the time of writing, when building a src package for a
                // package that contains an embedded package, the src package
                // also claims to embed the same package.
                "install": {"embedded": [{"pkg": "qt/5.12.6/embedded"}]},
            },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("maya:src/2019.2/src"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    assert_resolved!(solution, "maya", build =~ Build::Source);
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_embedded_package_unsolvable(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test when there is an embedded package
    // - the embedded package is added to the solution
    // - the embedded package conflicts with existing requests

    let repo = make_repo!(
        [
            {
                "pkg": "my-plugin",
                // the qt/5.13 requirement is available but conflicts with maya embedded
                "install": {"requirements": [{"pkg": "maya/2019"}, {"pkg": "qt/5.13"}]},
            },
            {
                "pkg": "maya/2019.2",
                "build": {"script": "echo BUILD"},
                "install": {"embedded": [{"pkg": "qt/5.12.6"}]},
            },
            {
                "pkg": "qt/5.13.0",
                "build": {"script": "echo BUILD"},
            },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("my-plugin"));

    let res = run_and_print_resolve_for_tests(&mut solver).await;
    assert!(res.is_err());
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_embedded_package_replaces_real_package(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test when there is an embedded package
    // - the embedded package is added to the solution
    // - any dependencies from the "real" package aren't part of the solution

    init_logging();
    let repo = make_repo!(
        [
            {
                "pkg": "unwanted-dep",
            },
            {
                "pkg": "thing-needs-plugin",
                "install": {"requirements": [{"pkg": "my-plugin"}]},
            },
            {
                "pkg": "my-plugin",
                "install": {"requirements": [
                    // Try to resolve qt first -- this should find the "real"
                    // package first.
                    {"pkg": "qt/5.12.6"},
                    {"pkg": "maya/2019"}
                ]},
            },
            {
                "pkg": "maya/2019.2",
                "install": {"embedded": [{"pkg": "qt/5.12.6"}]},
            },
            {
                "pkg": "qt/5.12.6", // same version as embedded
                "install": {"requirements": [{"pkg": "unwanted-dep"}]},
            },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    // Add qt to the request so "unwanted-dep" becomes part of the solution
    // temporarily.
    solver.add_request(pinned_request!("qt"));
    // Can't directly request "my-plugin" or it gets resolved before
    // "unwanted-dep" is added to solution.
    solver.add_request(pinned_request!("thing-needs-plugin"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    // At time of writing, this is a point where "unwanted-dep" is part of the
    // solution:
    //    State Resolved: qt/5.12.6/3I42H3S6, thing-needs-plugin/0/3I42H3S6, unwanted-dep/0/3I42H3S6

    assert_resolved!(solution, "qt", "5.12.6");
    assert_resolved!(
        solution,
        "qt",
        build =~ Build::Embedded(_)
    );
    assert_not_resolved!(solution, "unwanted-dep");
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_initial_request_impossible_masks_embedded_package_solution(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test when an embedded package and its parent package are
    // requested and impossible checks are enabled for initial
    // requests
    // - the embedded package will be found during the impossible checks
    // - the solver will find a solution using the embedded package
    init_logging();

    // Needs a repo with an embedded package, its parent package, and
    // a non-embedded different version of the same package name as
    // the embedded package.
    let repo = make_repo!(
        [
            {
                "pkg": "maya/2019.2",
                "install": {"embedded": [{"pkg": "qt/5.12.6"}]},
            },
            {
                "pkg": "qt/5.13.0",
            },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    // Ask for the embedded qt package first to ensure the embedded
    // package support and the impossible checks on the initial
    // requests work correctly.
    solver.add_request(pinned_request!("qt/5.12.6"));
    solver.add_request(pinned_request!("maya"));
    if let SolverImpl::Step(ref mut solver) = solver {
        solver.set_initial_request_impossible_checks(true);
    }

    match run_and_print_resolve_for_tests(&mut solver).await {
        Ok(solution) => {
            assert_resolved!(solution, "qt", "5.12.6");
            assert_resolved!(
                solution,
                "qt",
                build =~ Build::Embedded(_)
            );
        }
        Err(err) => {
            panic!("Expected a solution but solver errored with: {err}");
        }
    };
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_impossible_request_but_embedded_package_makes_solvable(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test when there is an embedded package
    // - the initial request depends on the same package as the embedded package
    // - an impossible request is found for the same package first
    // - one of the dependency branches leads to a package that has an embedded package that
    //   resolves the first requests
    // - the solution includes the embedded packages

    // needs/1.0.0 -> something
    //             -> somethingelse
    // something/2.4.0 -> maya
    // somethingelse/3.2.1 -> qt/5.12.6
    // qt/5.13.0
    // maya/2019.2 -> embeds qt/5.12.6
    init_logging();

    let repo = make_repo!(
        [
            {
                "pkg": "maya/2019.2",
                "build": {"script": "echo BUILD"},
                "install": {"embedded": [{"pkg": "qt/5.12.6"}]},
            },
            {
                "pkg": "qt/5.13.0",
                "build": {"script": "echo BUILD"},
            },
            {
                "pkg": "something/2.4.0",
                "build": {"script": "echo BUILD"},
                "install": {"requirements": [ {"pkg": "maya"}]},
            },
            {
                "pkg": "somethingelse/3.2.1",
                "build": {"script": "echo BUILD"},
                "install": {"requirements": [ {"pkg": "qt/5.12.6"}]},
            },
            {
                "pkg": "needs/1.0.0",
                "build": {"script": "echo BUILD"},
                "install": {"requirements": [ {"pkg": "something"}, {"pkg": "somethingelse"}]},
            }
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("needs"));
    if let SolverImpl::Step(ref mut solver) = solver {
        solver.set_resolve_validation_impossible_checks(true);
    }

    // The solutions is: needs/1.0.0 -> something/2.4.0 -> maya/2019.2 (embeds qt/5.12.6)
    //                               -> somethingelse/3.2.1 ----------------------^
    //
    // But the request for 'somethingelse' (made by needs/1.0.0) will
    // be found to generate an impossible request because there's no
    // qt that matches 5.12.6 among the non-embedded published
    // packages. And the lack of other choices will halt the search at
    // that point because the solver does not process all unresolved
    // requests before stopping and this is not an embedded package
    // cache for it to check.
    match run_and_print_resolve_for_tests(&mut solver).await {
        Ok(solution) => {
            assert_resolved!(solution, "qt", "5.12.6");
            assert_resolved!(
                solution,
                "qt",
                build =~ Build::Embedded(_)
            );
        }
        Err(err) => {
            // This should not happen
            panic!("Expected a solution, but got this error: {err}");
        }
    };
}

/// When multiple packages try to embed the same package the solver doesn't
/// panic.
#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_multiple_packages_embed_same_package(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
    #[values(true, false)] resolve_validation_impossible_checks: bool,
) {
    init_logging();

    let repo = make_repo!(
        [
            {
                "pkg": "embedded-pkg/1.0.0",
                "build": {"script": "echo BUILD"},
            },
            {
                "pkg": "dep1/1.0.0",
                "build": {"script": "echo BUILD"},
                "install": {"embedded": [{"pkg": "embedded-pkg/1.0.0"}]},
            },
            {
                "pkg": "dep2/1.0.0",
                "build": {"script": "echo BUILD"},
                "install": {"embedded": [{"pkg": "embedded-pkg/1.0.0"}]},
            },
            {
                "pkg": "top-level/1.0.0",
                "build": {"script": "echo BUILD"},
                "install": {"requirements": [
                    // Resolve the "real" package first
                    {"pkg": "embedded-pkg"},
                    // dep1 embeds 'embedded-pkg' and should eject the real one
                    {"pkg": "dep1"},
                    // dep2 also embeds 'embedded-pkg' and in the past would
                    // cause the solver to panic
                    {"pkg": "dep2"}]},
            },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("top-level"));
    if let SolverImpl::Step(ref mut solver) = solver {
        solver.set_resolve_validation_impossible_checks(resolve_validation_impossible_checks);
    }

    match run_and_print_resolve_for_tests(&mut solver).await {
        // step solver's error
        Err(Error::GraphError(ref graph_err))
            if matches!(&**graph_err, spk_solve_graph::Error::FailedToResolve(_)) => {}
        // resolvo solver's error
        Err(Error::FailedToResolve(_)) => {}
        Ok(_) => {
            panic!("No solution expected");
        }
        Err(err) => {
            panic!("Expected FailedToResolve, but got this error: {err}");
        }
    };
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_with_impossible_checks_in_build_keys(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    let options1 = option_map! {"dep" => "1.0.0"};
    let options2 = option_map! {"dep" => "2.0.0"};

    let dep1 = spec!({"pkg": "dep/1.0.0/3I42H3S6"});
    let dep2 = spec!({"pkg": "dep/2.0.0/3I42H3S6"});

    let a_spec = recipe!({
        "pkg": "pkg-a/1.0.0",
        "build": {"options": [{"pkg": "dep/1.0.0"}],
                  "variants": [{"pkg": "dep/=1.0.0"}, {"pkg": "dep/=2.0.0"}],
        },
        "install": {"requirements": [{"pkg": "dep", "fromBuildEnv": "x.x.x"}]},
    });

    let build1 = make_build!(a_spec, [dep1], options1);
    let build2 = make_build!(a_spec, [dep2], options2);
    // dep2 is deliberately not in the repo to generate an impossible
    // request when build2 is examined
    let repo = make_repo!([{"pkg": "pkg-top/1.2.3",
                            "install": { "requirements": [{"pkg": "pkg-a"}] }},
                           {"pkg": "dep/1.0.0"},
                           build1,
                           build2]);
    repo.publish_recipe(&a_spec).await.unwrap();
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("pkg-top"));
    // This is to exercise the check. The missing dep2 package will
    // ensure that the package that depends on dep1 is chosen.
    if let SolverImpl::Step(ref mut solver) = solver {
        solver.set_build_key_impossible_checks(true);
    }

    let packages = run_and_print_resolve_for_tests(&mut solver).await.unwrap();
    assert_resolved!(packages, "pkg-a", "1.0.0");
    assert_resolved!(packages, "dep", "1.0.0");
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_some_versions_conflicting_requests(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test when there is a package with some version that have a conflicting dependency
    // - the solver passes over the one with conflicting
    // - the solver logs compat info for versions with conflicts

    let repo = make_repo!(
        [
            {
                "pkg": "my-lib",
                "install": {
                    // python 2.7 requirement will conflict with the first (2.1) build of dep
                    "requirements": [{"pkg": "python/=2.7.5"}, {"pkg": "dep/2"}]
                },
            },
            {
                "pkg": "dep/2.1.0",
                "install": {"requirements": [{"pkg": "python/=3.7.3"}]},
            },
            {
                "pkg": "dep/2.0.0",
                "install": {"requirements": [{"pkg": "python/=2.7.5"}]},
            },
            {"pkg": "python/2.7.5"},
            {"pkg": "python/3.7.3"},
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("my-lib"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    assert_resolved!(solution, "dep", "2.0.0");
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_embedded_request_invalidates(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test when a package is resolved with an incompatible embedded pkg
    // - the solver tries to resolve the package
    // - there is a conflict in the embedded request

    let repo = make_repo!(
        [
            {
                "pkg": "my-lib",
                "install": {
                    // python 2.7 requirement will conflict with the maya embedded one
                    "requirements": [{"pkg": "python/3.7"}, {"pkg": "maya/2020"}]
                },
            },
            {
                "pkg": "maya/2020",
                "install": {"embedded": [{"pkg": "python/2.7.5"}]},
            },
            {"pkg": "python/2.7.5"},
            {"pkg": "python/3.7.3"},
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("python"));
    solver.add_request(pinned_request!("my-lib"));

    let res = run_and_print_resolve_for_tests(&mut solver).await;

    assert!(res.is_err());
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_unknown_package_options(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test when a package is requested with specific options (eg: pkg.opt)
    // - the solver ignores versions that don't define the option
    // - the solver resolves versions that do define the option

    let repo = make_repo!([{"pkg": "my-lib/2.0.0"}]);
    let repo = wrap_repo_for_test(repo, use_index).await;
    let repo = Arc::new(repo);
    solver.add_repository(repo.clone());

    // this option is specific to the my-lib package and is not known by the package
    solver.add_request(pinned_request!({"var": "my-lib.something/value"}));
    solver.add_request(pinned_request!("my-lib"));

    let res = run_and_print_resolve_for_tests(&mut solver).await;
    assert!(res.is_err());

    // this time we don't request that option, and it should be ok
    solver.reset();
    solver.add_repository(repo);
    solver.add_request(pinned_request!("my-lib"));
    run_and_print_resolve_for_tests(&mut solver).await.unwrap();
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_var_requirements(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test what happens when a dependency is added which is incompatible
    // with an existing request in the stack
    let repo = make_repo!(
        [
            {
                "pkg": "python/2.7.5",
                "build": {"options": [{"var": "abi", "static": "cp27mu"}]},
            },
            {
                "pkg": "python/3.7.3",
                "build": {"options": [{"var": "abi", "static": "cp37m"}]},
            },
            {
                "pkg": "my-app/1.0.0",
                "install": {
                    "requirements": [{"pkg": "python"}, {"var": "python.abi/cp27mu"}]
                },
            },
            {
                "pkg": "my-app/2.0.0",
                "install": {
                    "requirements": [{"pkg": "python"}, {"var": "python.abi/cp37m"}]
                },
            },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;
    let repo = Arc::new(repo);

    solver.add_repository(repo.clone());
    solver.add_request(pinned_request!("my-app/2"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    assert_resolved!(solution, "my-app", "2.0.0");
    assert_resolved!(solution, "python", "3.7.3");

    // requesting the older version of my-app should force old python abi
    solver.reset();
    solver.add_repository(repo);
    solver.add_request(pinned_request!("my-app/1"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    assert_resolved!(solution, "python", "2.7.5");
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_var_requirements_unresolve(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test when a package is resolved that conflicts in var requirements
    //  - the solver should unresolve the solved package
    //  - the solver should resolve a new version of the package with the right version
    let repo = make_repo!(
        [
            {
                "pkg": "python/2.7.5",
                "build": {"options": [{"var": "abi", "static": "cp27"}]},
            },
            {
                "pkg": "python/3.7.3",
                "build": {"options": [{"var": "abi", "static": "cp37"}]},
            },
            {
                "pkg": "my-app/1.0.0",
                "install": {
                    "requirements": [{"pkg": "python"}, {"var": "python.abi/cp27"}]
                },
            },
            {
                "pkg": "my-app/2.0.0",
                "install": {"requirements": [{"pkg": "python"}, {"var": "abi/cp27"}]},
            },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;
    let repo = Arc::new(repo);

    solver.add_repository(repo.clone());
    // python is resolved first to get 3.7
    solver.add_request(pinned_request!("python"));
    // the addition of this app constrains the python.abi to 2.7
    solver.add_request(pinned_request!("my-app/1"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    assert_resolved!(solution, "my-app", "1.0.0");
    assert_resolved!(solution, "python", "2.7.5", "should re-resolve python");

    solver.reset();
    solver.add_repository(repo);
    // python is resolved first to get 3.7
    solver.add_request(pinned_request!("python"));
    // the addition of this app constrains the global abi to 2.7
    solver.add_request(pinned_request!("my-app/2"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    assert_resolved!(solution, "my-app", "2.0.0");
    assert_resolved!(solution, "python", "2.7.5", "should re-resolve python");
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_build_options_dont_affect_compat(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test when a package is resolved with some build option
    //  - that option can conflict with another packages build options
    //  - as long as there is no explicit requirement on that option's value

    let dep_v1 = spec!({"pkg": "build-dep/1.0.0/3I42H3S6"});
    let dep_v2 = spec!({"pkg": "build-dep/2.0.0/3I42H3S6"});

    let a_spec = recipe!({
        "pkg": "pkga/1.0.0",
        "build": {"options": [{"pkg": "build-dep/=1.0.0"}, {"var": "debug/on"}]},
    });

    let b_spec = recipe!({
        "pkg": "pkgb/1.0.0",
        "build": {"options": [{"pkg": "build-dep/=2.0.0"}, {"var": "debug/off"}]},
    });

    let a_build = make_build!(a_spec, [dep_v1]);
    let b_build = make_build!(b_spec, [dep_v2]);
    let repo = make_repo!([a_build, b_build,]);
    repo.publish_recipe(&a_spec).await.unwrap();
    repo.publish_recipe(&b_spec).await.unwrap();
    let repo = wrap_repo_for_test(repo, use_index).await;
    let repo = Arc::new(repo);

    solver.add_repository(repo.clone());
    // a gets resolved and adds options for debug/on and build-dep/1
    // to the set of options in the solver
    solver.add_request(pinned_request!("pkga"));
    // b is not affected and can still be resolved
    solver.add_request(pinned_request!("pkgb"));

    run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    solver.reset();
    solver.add_repository(repo.clone());
    solver.add_repository(repo);
    solver.add_request(pinned_request!("pkga"));
    solver.add_request(pinned_request!("pkgb"));
    // this time the explicit request will cause a failure
    solver.add_request(pinned_request!({"var": "build-dep/=1.0.0"}));

    let res = run_and_print_resolve_for_tests(&mut solver).await;
    assert!(res.is_err());
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_option_compat_intersection(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // A var option for spi-platform/~2022.4.1.4 should be able to resolve
    // with a build of openimageio that requires spi-platform/~2022.4.1.3.

    let spi_platform_1_0 = make_build!({"pkg": "spi-platform/1.0", "compat": "x.x.a.b"});
    let spi_platform_2022_4_1_3 =
        make_build!({"pkg": "spi-platform/2022.4.1.3", "compat": "x.x.a.b"});
    let spi_platform_2022_4_1_4 =
        make_build!({"pkg": "spi-platform/2022.4.1.4", "compat": "x.x.a.b"});
    let openimageio_1_2_3 = make_build!(
            {
                "pkg": "openimageio/1.2.3",
                "build": {
                    "options": [
                        { "pkg": "spi-platform/~2022.4.1.3" },
                    ],
                },
            },
            [spi_platform_2022_4_1_3]
    );

    let repo = make_repo!([
        spi_platform_1_0,
        spi_platform_2022_4_1_3,
        spi_platform_2022_4_1_4,
        openimageio_1_2_3,
    ]);
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!({"var": "spi-platform/~2022.4.1.4"}));
    solver.add_request(pinned_request!({"pkg": "openimageio"}));

    let _ = run_and_print_resolve_for_tests(&mut solver).await.unwrap();
}

#[rstest]
#[case::step(step_solver())]
#[tokio::test]
async fn test_solver_components(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test when a package is requested with specific components
    // - all the aggregated components are selected in the resolve
    // - the final build has published layers for each component

    let repo = make_repo!(
        [
            {
                "pkg": "python/3.7.3",
                "install": {
                    "components": [
                        {"name": "interpreter"},
                        {"name": "lib"},
                        {"name": "doc"},
                    ]
                },
            },
            {
                "pkg": "pkga",
                "install": {
                    "requirements": [{"pkg": "python:lib/3.7.3"}, {"pkg": "pkgb"}]
                },
            },
            {
                "pkg": "pkgb",
                "install": {"requirements": [{"pkg": "python:{doc,interpreter,run}"}]},
            },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("pkga"));
    solver.add_request(pinned_request!("pkgb"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    let resolved = solution
        .get("python")
        .unwrap()
        .request
        .pkg
        .components
        .clone();
    let expected = ["interpreter", "doc", "lib", "run"]
        .iter()
        .map(|c| Component::parse(c).map_err(|err| err.into()))
        .map(Result::unwrap)
        .collect();
    assert_eq!(resolved, expected);
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_components_interaction_with_embeds(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // Test that a package can have a component that embeds a specific
    // component of some other package. This package must be included in a
    // solution to satisfy a request for that package+component combo.

    let repo = make_repo!(
        [
            {
                "pkg": "real-pkg/1.0.0",
                "install": {
                    "components": [
                        {"name": "comp1"},
                        {"name": "comp2"},
                    ]
                },
            },
            {
                "pkg": "fake-pkg/1.0.0",
                "install": {
                    "components": [
                        {
                            "name": "comp1",
                            "embedded_packages": [
                                "real-pkg:comp1",
                            ]
                        },
                        {
                            "name": "comp2",
                            "embedded_packages": [
                                "real-pkg:comp2",
                            ]
                        },
                    ],
                    "embedded": [{
                        "pkg": "real-pkg/1.0.0",
                        "install": {
                            "components": [
                                {"name": "comp1"},
                                {"name": "comp2"},
                            ]
                        }
                    }]
                },
            },
            {
                "pkg": "victim/1.0.0",
                "install": {
                    "requirements": [
                        {"pkg": "real-pkg:comp2/1.0.0"},
                    ]
                },
            },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    // Deliberately not asking for comp2 of fake-pkg. This should be
    // included in the solution because it's required by victim.
    solver.add_request(pinned_request!("fake-pkg:comp1"));
    solver.add_request(pinned_request!("victim"));

    let Ok(solution) = run_and_print_resolve_for_tests(&mut solver)
        .await
        .tap_err(|e| eprintln!("{e}"))
    else {
        panic!("Expected a valid solution");
    };

    let resolved = solution
        .get("fake-pkg")
        .unwrap()
        .request
        .pkg
        .components
        .clone();
    let expected = ["comp1", "comp2"]
        .iter()
        .map(|c| Component::parse(c).map_err(|err| err.into()))
        .map(Result::unwrap)
        .collect();
    assert_eq!(resolved, expected);
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_components_when_no_components_requested(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test when a package is requested with no components and the
    // package is one that has components
    // - the default component(s) should be the ones in the resolve
    //   for that package
    let repo = make_repo!(
        [
            {
                "pkg": "python/3.7.3",
                "install": {
                    "components": [
                        {"name": "interpreter"},
                        {"name": "lib"},
                        {"name": "doc"},
                    ]
                },
            },
            {
                "pkg": "pkga",
                "install": {
                    "requirements": [{"pkg": "python/3.7.3"}, {"pkg": "pkgb"}]
                },
            },
            {
                "pkg": "pkgb",
                "install": {"requirements": [{"pkg": "python"}]},
            },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("pkga"));
    solver.add_request(pinned_request!("pkgb"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    let resolved = solution
        .get("python")
        .unwrap()
        .request
        .pkg
        .components
        .clone();
    let expected = [Component::default_for_run()]
        .iter()
        .map(|c| Component::parse(c).map_err(|err| err.into()))
        .map(Result::unwrap)
        .collect();
    assert_eq!(resolved, expected);
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_src_package_request_when_no_components_requested(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test when a /src package build is requested with no components
    // and a matching package with a /src package build exists in the repo
    // - the solver should resolve to the /src package build
    let repo = make_repo!(
        [
            {
                "pkg": "mypkg/1.2.3",
            },
            {
                "pkg": "mypkg/1.2.3/src",
            },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));

    let req = pinned_request!("mypkg/1.2.3/src");
    solver.add_request(req);

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();
    let resolved = solution.get("mypkg").unwrap().spec.ident().clone();

    let expected = build_ident!("mypkg/1.2.3/src");
    assert_eq!(resolved, expected);
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_all_component(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test when a package is requested with the 'all' component
    // - all the specs components are selected in the resolve
    // - the final build has published layers for each component

    let repo = make_repo!(
        [
            {
                "pkg": "python/3.7.3",
                "install": {
                    "components": [
                        {"name": "bin", "uses": ["lib"]},
                        {"name": "lib"},
                        {"name": "doc"},
                        {"name": "dev", "uses": ["doc"]},
                    ]
                },
            },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("python:all"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    let resolved = solution.get("python").unwrap();
    assert_eq!(resolved.request.pkg.components.len(), 1);
    assert_eq!(
        resolved.request.pkg.components.iter().next(),
        Some(&Component::All)
    );
    assert_resolved!(
        solution,
        "python",
        components = ["bin", "build", "dev", "doc", "lib", "run"]
    );
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_component_availability(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test when a package is requested with some component
    // - all the specs components are selected in the resolve
    // - the final build has published layers for each component

    let spec373 = recipe!({
        "pkg": "python/3.7.3",
        "install": {
            "components": [
                {"name": "bin", "uses": ["lib"]},
                {"name": "lib"},
            ]
        },
    });
    let spec372 = recipe!({
        "pkg": "python/3.7.2",
        "install": {
            "components": [
                {"name": "bin", "uses": ["lib"]},
                {"name": "lib"},
            ]
        },
    });
    let spec371 = recipe!({
        "pkg": "python/3.7.1",
        "install": {
            "components": [
                {"name": "bin", "uses": ["lib"]},
                {"name": "lib"},
            ]
        },
    });

    // the first pkg has what we want on paper, but didn't actually publish
    // the components that we need (missing bin)
    let (build373, cmpt373) = make_build_and_components!(spec373, [], {}, ["lib"]);
    // the second pkg has what we request, but is missing a dependant component (lib)
    let (build372, cmpt372) = make_build_and_components!(spec372, [], {}, ["bin"]);
    // but the last/lowest version number has a publish for all components
    // and should be the one that is selected because of this
    let (build371, cmpt371) = make_build_and_components!(spec371, [], {}, ["bin", "lib"]);
    let repo = make_repo!([
        (build373, cmpt373),
        (build372, cmpt372),
        (build371, cmpt371),
    ]);
    repo.publish_recipe(&spec373).await.unwrap();
    repo.publish_recipe(&spec372).await.unwrap();
    repo.publish_recipe(&spec371).await.unwrap();
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("python:bin"));

    let solution = run_and_print_resolve_for_tests(&mut solver)
        .await
        .tap_err(|e| eprintln!("{e}"))
        .unwrap();

    assert_resolved!(
        solution,
        "python",
        "3.7.1",
        "should resolve the only version with all the components we need actually published"
    );
    assert_resolved!(solution, "python", components = ["bin", "lib"]);
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_build_component_ifalreadypresent_uses_build_context(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    let repo = make_repo!(
        [
            {"pkg": "dep/1.0.0"},
            {"pkg": "dep/1.0.1"},
            {
                "pkg": "dep-carrier/1.0.0",
                "install": {
                    "components": [
                        {
                            "name": "build",
                            "requirements": [
                                {"pkg": "dep/=1.0.0", "include": "IfAlreadyPresent"}
                            ]
                        },
                        {
                            "name": "run",
                            "requirements": [
                                {"pkg": "dep/Binary:1.0.0", "include": "IfAlreadyPresent"}
                            ]
                        }
                    ]
                }
            }
        ]
    );
    let repo = Arc::new(wrap_repo_for_test(repo, use_index).await);

    solver.add_repository(repo.clone());
    solver.add_request(pinned_request!("dep-carrier:build"));
    solver.add_request(pinned_request!("dep:build"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();
    assert_resolved!(solution, "dep", "1.0.0");

    solver.reset();
    solver.add_repository(repo);
    solver.add_request(pinned_request!("dep-carrier"));
    solver.add_request(pinned_request!("dep/=1.0.1"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    assert_resolved!(solution, "dep", "1.0.1");
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_build_component_ifalreadypresent_reconsiders_existing_build_request(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    let repo = make_repo!(
        [
            {"pkg": "dep/1.0.0"},
            {"pkg": "dep/1.0.1"},
            {
                "pkg": "dep-carrier/1.0.0",
                "install": {
                    "components": [
                        {
                            "name": "build",
                            "requirements": [
                                {"pkg": "dep/=1.0.0", "include": "IfAlreadyPresent"}
                            ]
                        }
                    ]
                }
            }
        ]
    );
    let repo = Arc::new(wrap_repo_for_test(repo, use_index).await);

    solver.add_repository(repo);
    solver.add_request(pinned_request!("dep:build"));
    solver.add_request(pinned_request!("dep-carrier:build"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();
    assert_resolved!(solution, "dep", "1.0.0");
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_build_component_ifalreadypresent_reconsiders_dependent_package(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    let repo = make_repo!(
        [
            {"pkg": "dep/1.0.0"},
            {"pkg": "dep/1.0.1"},
            {
                "pkg": "consumer/1.0.0",
                "install": {"requirements": [{"pkg": "dep/=1.0.0"}]},
            },
            {
                "pkg": "consumer/1.0.1",
                "install": {"requirements": [{"pkg": "dep/=1.0.1"}]},
            },
            {
                "pkg": "dep-carrier/1.0.0",
                "install": {
                    "components": [
                        {
                            "name": "build",
                            "requirements": [
                                {"pkg": "dep/=1.0.0", "include": "IfAlreadyPresent"}
                            ]
                        }
                    ]
                }
            }
        ]
    );
    let repo = Arc::new(wrap_repo_for_test(repo, use_index).await);

    solver.add_repository(repo);
    solver.add_request(pinned_request!("consumer"));
    solver.add_request(pinned_request!("dep:build"));
    solver.add_request(pinned_request!("dep-carrier:build"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();
    assert_resolved!(solution, "consumer", "1.0.0");
    assert_resolved!(solution, "dep", "1.0.0");
}

/// A build-component `IfAlreadyPresent` requirement must also be honored
/// against an *embedded* package that was resolved earlier. The embedded
/// version is dictated by its provider, so satisfying the tightened request
/// requires reconsidering the provider rather than the embedded package.
#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_build_component_ifalreadypresent_reconsiders_embedded_package(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    let repo = make_repo!(
        [
            {
                "pkg": "embedder/1.0.0",
                "install": {"embedded": [{"pkg": "embedded/1.0.0"}]},
            },
            {
                "pkg": "embedder/2.0.0",
                "install": {"embedded": [{"pkg": "embedded/2.0.0"}]},
            },
            {
                "pkg": "dep-carrier/1.0.0",
                "install": {
                    "components": [
                        {
                            "name": "build",
                            "requirements": [
                                {"pkg": "embedded/=1.0.0", "include": "IfAlreadyPresent"}
                            ]
                        }
                    ]
                }
            }
        ]
    );
    let repo = Arc::new(wrap_repo_for_test(repo, use_index).await);

    solver.add_repository(repo);
    // `embedder` resolves to its highest version (2.0.0) first, providing the
    // embedded `embedded/2.0.0`. The `dep-carrier` build component then pins
    // `embedded` to `=1.0.0`, which the resolved embedded build cannot
    // satisfy, so the solver must reconsider `embedder` at `1.0.0`.
    solver.add_request(pinned_request!("embedder"));
    solver.add_request(pinned_request!("dep-carrier:build"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();
    assert_resolved!(solution, "embedder", "1.0.0");
    assert_resolved!(solution, "embedded", "1.0.0");
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_component_requirements(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test when a component has its own list of requirements
    // - the requirements are added to the existing set of requirements
    // - the additional requirements are resolved
    // - even if it's a component that's only used by the one that was requested

    let repo = make_repo!(
        [
            {
                "pkg": "mypkg/1.0.0",
                "install": {
                    "requirements": [{"pkg": "dep"}],
                    "components": [
                        {"name": "build", "uses": ["build2"]},
                        {"name": "build2", "requirements": [{"pkg": "depb"}]},
                        {"name": "run", "requirements": [{"pkg": "depr"}]},
                    ],
                },
            },
            {"pkg": "dep"},
            {"pkg": "depb"},
            {"pkg": "depr"},
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;
    let repo = Arc::new(repo);

    solver.add_repository(repo.clone());
    solver.add_request(pinned_request!("mypkg:build"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    solution.get("dep").expect("should exist");
    solution.get("depb").expect("should exist");
    assert!(solution.get("depr").is_none());

    solver.reset();
    solver.add_repository(repo);
    solver.add_request(pinned_request!("mypkg:run"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    solution.get("dep").expect("should exist");
    solution.get("depr").expect("should exist");
    assert!(solution.get("depb").is_none());
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_component_requirements_extending(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test when an additional component is requested after a package is resolved
    // - the new components requirements are still added and resolved

    let repo = make_repo!(
        [
            {
                "pkg": "depa",
                "install": {
                    "components": [
                        {"name": "run", "requirements": [{"pkg": "depc"}]},
                    ],
                },
            },
            {"pkg": "depb", "install": {"requirements": [{"pkg": "depa:run"}]}},
            {"pkg": "depc"},
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;

    solver.add_repository(Arc::new(repo));
    // the initial resolve of this component will add no new requirements
    solver.add_request(pinned_request!("depa:build"));
    // depb has its own requirement on depa:run, which, also
    // has a new requirement on depc
    solver.add_request(pinned_request!("depb"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    solution.get("depc").expect("should exist");
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_component_embedded(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test when a component has its own list of embedded packages
    // - the embedded package is immediately selected
    // - it must be compatible with any previous requirements

    let repo = make_repo!(
        [
            {
                "pkg": "mypkg/1.0.0",
                "install": {
                    "components": [
                        {"name": "build", "embedded_packages": ["dep-e1:all"]},
                        {"name": "run", "embedded_packages": ["dep-e2:all"]},
                    ],
                    "embedded": [
                        {"pkg": "dep-e1/1.0.0"},
                        {"pkg": "dep-e2/1.0.0"},
                    ],
                },
            },
            {"pkg": "dep-e1/1.0.0"},
            {"pkg": "dep-e1/2.0.0"},
            {"pkg": "dep-e2/1.0.0"},
            {"pkg": "dep-e2/2.0.0"},
            {
                "pkg": "downstream1",
                "install": {
                    "requirements": [{"pkg": "dep-e1"}, {"pkg": "mypkg:build"}]
                },
            },
            {
                "pkg": "downstream2",
                "install": {
                    "requirements": [{"pkg": "dep-e2/2.0.0"}, {"pkg": "mypkg:run"}]
                },
            },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;
    let repo = Arc::new(repo);

    solver.add_repository(repo.clone());
    solver.add_request(pinned_request!("downstream1"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    assert_resolved!(
        solution,
        "dep-e1",
        build =~ Build::Embedded(_)
    );

    solver.reset();
    solver.add_repository(repo);
    solver.add_request(pinned_request!("downstream2"));

    // should fail because the one embedded package
    // does not meet the requirements in downstream spec

    let res = run_and_print_resolve_for_tests(&mut solver).await;

    assert!(res.is_err());
}

/// A custom parent component must request the declared child components,
/// including their requirements, rather than a child component of its own name.
/// The embedding component may be requested indirectly through `uses`.
#[rstest]
#[case::run("usd:run", &["run"])]
#[case::multiple("usd:{build,run}", &["build", "run"])]
#[case::all("usd:all", &["build", "run"])]
#[tokio::test]
async fn test_solver_component_embedded_mapped_components(
    #[values(false, true)] use_index: bool,
    #[values(false, true)] via_uses: bool,
    #[case] embedded_request: &str,
    #[case] expected_components: &[&str],
) {
    let mut solver = resolvo_solver();
    let components = if via_uses {
        serde_json::json!([
            {"name": "usd", "embedded": [embedded_request]},
            {"name": "without-monitor-output", "uses": ["usd"]},
        ])
    } else {
        serde_json::json!([
            {"name": "without-monitor-output", "embedded": [embedded_request]},
        ])
    };
    let repo = make_repo!(
        [
            {
                "pkg": "nuke/16.0.9+r.1",
                "install": {
                    "components": components,
                    "embedded": [{
                        "pkg": "usd/24.5.0.0",
                        "install": {
                            "components": [
                                {"name": "build", "requirements": [{"pkg": "usd-devel"}]},
                                {"name": "run", "requirements": [{"pkg": "usd-runtime"}]},
                            ],
                        },
                    }],
                },
            },
            {"pkg": "usd-runtime/1.0.0"},
            {"pkg": "usd-devel/1.0.0"},
            {
                "pkg": "nuke-tools/1.0.0",
                "install": {"requirements": [{"pkg": "usd:run/24.5.0.0"}]},
            },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;
    solver.add_repository(Arc::new(repo));
    solver.add_request(pinned_request!("nuke:without-monitor-output/=16.0.9+r.1"));
    solver.add_request(pinned_request!("nuke-tools"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    let mut expected_parent_components =
        std::collections::BTreeSet::from([Component::Named("without-monitor-output".into())]);
    if via_uses {
        expected_parent_components.insert(Component::Named("usd".into()));
    }
    assert_eq!(
        solution.get("nuke").unwrap().request.pkg.components,
        expected_parent_components,
    );
    assert_resolved!(solution, "usd", build =~ Build::Embedded(_));
    assert_resolved!(solution, "usd-runtime", "1.0.0");
    assert_eq!(
        solution.get("usd").unwrap().request.pkg.components,
        expected_components
            .iter()
            .map(|component| component.parse::<Component>().unwrap())
            .collect(),
    );
    assert_eq!(
        solution.get("usd-devel").is_some(),
        expected_components.contains(&"build"),
    );
}

/// One owning component is enough to provide an embedded component; other
/// owners must not introduce their unrelated requirements into the solution.
#[rstest]
#[case::parent_only(false, true)]
#[case::embedded_first(true, true)]
#[case::embedded_only(true, false)]
#[tokio::test]
async fn test_solver_component_embedded_alternative_owners(
    #[values(false, true)] use_index: bool,
    #[case] request_embedded: bool,
    #[case] request_parent: bool,
) {
    let mut solver = resolvo_solver();
    let repo = make_repo!(
        [
            {
                "pkg": "nuke/16.0.9+r.1",
                "install": {
                    "components": [
                        {"name": "run", "requirements": [{"pkg": "missing"}]},
                        {
                            "name": "usd",
                            "embedded": ["usd:run/24.5.0.0"],
                            "requirements": [{"pkg": "missing"}],
                        },
                        {
                            "name": "without-monitor-output",
                            "embedded": ["usd:run/24.5.0.0"],
                        },
                    ],
                    "embedded": [{"pkg": "usd/24.5.0.0"}],
                },
            },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;
    solver.add_repository(Arc::new(repo));
    if request_embedded {
        solver.add_request(pinned_request!("usd:run"));
    }
    if request_parent {
        solver.add_request(pinned_request!("nuke:without-monitor-output/=16.0.9+r.1"));
    }

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();

    assert_eq!(
        solution.get("nuke").unwrap().request.pkg.components,
        [Component::Named("without-monitor-output".into())].into(),
    );
    assert_resolved!(solution, "usd", build =~ Build::Embedded(_));
}

#[rstest]
#[case::comp1(&["mypkg:comp1", "dep-e1:comp1"], true)]
#[case::comp2(&["mypkg:comp2", "dep-e1:comp2"], false)]
#[tokio::test]
async fn test_solver_component_embedded_component_requirements(
    #[values(step_solver(), resolvo_solver())] mut solver: SolverImpl,
    #[values(false, true)] use_index: bool,
    #[case] packages_to_request: &[&str],
    #[case] expected_solve_result: bool,
) {
    // test a component with embedded packages that have their own requirements
    // - the requirements are added to the solution

    let repo = make_repo!(
        [
            {
                "pkg": "mypkg/1.0.0",
                "install": {
                    "components": [
                        {"name": "comp1"},
                        {"name": "comp2"},
                    ],
                    "embedded": [
                        {"pkg": "dep-e1/1.0.0",
                         "install": {"components": [
                                        // comp1 requires a package that exists
                                        {"name": "comp1", "requirements": [{"pkg": "dep-e2/1.0.0"}]},
                                        // comp2 requires a package that does not exist
                                        {"name": "comp2", "requirements": [{"pkg": "dep-e3/1.0.0"}]}
                                    ]}
                        },
                    ],
                },
            },
            {"pkg": "dep-e2/1.0.0"},
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;
    let repo = Arc::new(repo);

    solver.add_repository(repo);
    for package_to_request in packages_to_request {
        solver.add_request(pinned_request!(package_to_request));
        println!("Requesting: {package_to_request}");
    }

    match run_and_print_resolve_for_tests(&mut solver)
        .await
        .tap_err(|e| eprintln!("{e}"))
    {
        Ok(solution) => {
            assert!(expected_solve_result, "expected solve to fail");

            assert_resolved!(solution, "dep-e2", "1.0.0");
        }
        Err(_) => {
            assert!(!expected_solve_result, "expected solve to succeed");
        }
    }
}

#[rstest]
#[case::downstream1("downstream1", true)]
#[case::downstream2("downstream2", true)]
#[case::downstream3("downstream3", false)]
#[tokio::test]
async fn test_solver_component_embedded_multiple_versions(
    #[values(step_solver(), resolvo_solver())] mut solver: SolverImpl,
    #[values(false, true)] use_index: bool,
    #[case] package_to_request: &str,
    #[case] expected_solve_result: bool,
) {
    // test when different components embed different versions of the same
    // embedded package
    // - requesting individual components should select the correct version of
    //   the embedded package

    let repo = make_repo!(
        [
            {
                "pkg": "mypkg/1.0.0",
                "install": {
                    "components": [
                        {"name": "build", "embedded": ["dep-e1:all/1.0.0"]},
                        {"name": "run", "embedded": ["dep-e1:all/2.0.0"]},
                    ],
                    "embedded": [
                        {"pkg": "dep-e1/1.0.0"},
                        {"pkg": "dep-e1/2.0.0"},
                    ],
                },
            },
            {"pkg": "dep-e1/1.0.0"},
            {"pkg": "dep-e1/2.0.0"},
            // Should solve
            {
                "pkg": "downstream1",
                "install": {
                    "requirements": [{"pkg": "dep-e1/1.0.0"}, {"pkg": "mypkg:build"}]
                },
            },
            // Should solve
            {
                "pkg": "downstream2",
                "install": {
                    "requirements": [{"pkg": "dep-e1/2.0.0"}, {"pkg": "mypkg:run"}]
                },
            },
            // Should not solve
            {
                "pkg": "downstream3",
                "install": {
                    "requirements": [{"pkg": "dep-e1/1.0.0"}, {"pkg": "mypkg:run"}]
                },
            },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;
    let repo = Arc::new(repo);

    solver.add_repository(repo);
    solver.add_request(pinned_request!(package_to_request));

    match run_and_print_resolve_for_tests(&mut solver)
        .await
        .tap_err(|e| eprintln!("{e}"))
    {
        Ok(solution) => {
            assert!(expected_solve_result, "expected solve to fail");

            assert_resolved!(
                solution,
                "dep-e1",
                build =~ Build::Embedded(_)
            );
        }
        Err(_) => {
            assert!(!expected_solve_result, "expected solve to succeed");
        }
    }
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_component_embedded_incompatible_requests(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // test when different components of a package embedded packages that
    // make incompatible requests

    let repo = make_repo!(
        [
            {
                "pkg": "mypkg/1.0.0",
                "install": {
                    "components": [
                        {"name": "comp1"},
                        {"name": "comp2"},
                    ],
                    "embedded": [
                        {"pkg": "dep-e1/1.0.0",
                         "install": {"components": [
                                        {"name": "comp1", "requirements": [{"pkg": "dep-e2/1.0.0"}]},
                                        {"name": "comp2", "requirements": [{"pkg": "dep-e2/2.0.0"}]}
                                    ]}
                        },
                    ],
                },
            },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;
    let repo = Arc::new(repo);

    solver.add_repository(repo);
    solver.add_request(pinned_request!("mypkg:comp1"));
    solver.add_request(pinned_request!("mypkg:comp2"));

    run_and_print_resolve_for_tests(&mut solver)
        .await
        .expect_err("expected solve to fail");
}

#[rstest]
fn test_solver_get_request_validator() {
    let solver = StepSolver::default();
    let resolve_validator = solver.request_validator();
    assert!(
        resolve_validator.num_possible_hits() == 0,
        "A new solver should return a new resolve validator"
    )
}

#[rstest]
#[tokio::test]
async fn test_request_default_component() {
    let mut solver = StepSolver::default();
    solver.add_request(pinned_request!("python/3.7.3"));
    let state = solver.get_initial_state();
    let request = state
        .get_pkg_requests()
        .iter()
        .next()
        .expect("solver should have a request");
    assert_eq!(
        request.pkg.components,
        vec![Component::default_for_run()].into_iter().collect(),
        "solver should inject a default run component if not otherwise given"
    )
}

#[rstest]
fn test_error_frequency() {
    let mut solver = StepSolver::default();

    let mut errors = solver.error_frequency();
    assert!(errors.is_empty());

    let an_error: String = "An error".to_string();
    solver.increment_error_count(ErrorDetails::Message(an_error.clone()));
    errors = solver.error_frequency();
    assert!(errors.len() == 1);

    solver.increment_error_count(ErrorDetails::Message(an_error.clone()));
    errors = solver.error_frequency();
    assert!(errors.len() == 1);

    match errors.get(&an_error) {
        Some(error_freq) => assert!(
            error_freq.counter == 2,
            " error frequency count for error was incorrect, it should be 2 not {}",
            error_freq.counter
        ),
        None => panic!("error frequency count for error was missing, should have been 2"),
    }
}

#[rstest]
fn test_error_frequency_get_message_for_string_error() {
    let mut solver = StepSolver::default();

    let an_error: String = "An error".to_string();
    solver.increment_error_count(ErrorDetails::Message(an_error.clone()));
    let errors = solver.error_frequency();

    match errors.get(&an_error) {
        Some(error_freq) => assert!(
            error_freq.get_message(an_error.clone()) == an_error,
            " error frequency get_message for a string error should be the same as the error key not: {}",
            an_error.clone()
        ),
        None => panic!("error frequency for an_error was missing"),
    }
}

#[rstest]
fn test_error_frequency_get_message_for_couldnotsatisfy_error() {
    let mut solver = StepSolver::default();

    let error = "my-pkg";
    let request = PkgRequest::new(
        parse_ident_range(error).unwrap(),
        RequestedBy::CommandLineRequest(InitialRawRequest(error.to_string())),
    );

    solver.increment_error_count(ErrorDetails::CouldNotSatisfy(
        request.pkg.to_string(),
        request.get_requesters(),
    ));
    let errors: &std::collections::HashMap<String, ErrorFreq> = solver.error_frequency();

    match errors.get(&request.pkg.to_string()) {
        Some(error_freq) => assert!(
            error_freq.get_message(request.pkg.to_string()) != request.pkg.to_string(),
            " error frequency get_message for a 'could not satisfy' error should be more than the error key not: {}",
            error_freq.get_message(request.pkg.to_string())
        ),
        None => panic!("error frequency for a 'could not satisfy' error was missing"),
    }
}

#[rstest]
fn test_error_frequency_get_message_for_couldnotsatisfy_error_multiple() {
    let mut solver = StepSolver::default();

    let error = "my-pkg";
    let request = PkgRequest::new(
        parse_ident_range(error).unwrap(),
        RequestedBy::CommandLineRequest(InitialRawRequest("my-pkg".to_string())),
    );

    solver.increment_error_count(ErrorDetails::CouldNotSatisfy(
        request.pkg.to_string(),
        request.get_requesters(),
    ));
    solver.increment_error_count(ErrorDetails::CouldNotSatisfy(
        request.pkg.to_string(),
        vec![RequestedBy::SpkInternalTest],
    ));
    let errors: &std::collections::HashMap<String, ErrorFreq> = solver.error_frequency();

    match errors.get(&request.pkg.to_string()) {
        Some(error_freq) => {
            assert!(
                error_freq.counter == 2,
                "error frequency counter for 2 occurrences of the same 'could not satisfy' error should be 2, not: {}",
                error_freq.counter
            );
            assert!(
                error_freq.get_message(request.pkg.to_string()) != request.pkg.to_string(),
                " error frequency get_message for a 'could not satisfy' error should be more than the error key not: {}",
                error_freq.get_message(request.pkg.to_string())
            )
        }
        None => panic!("error frequency for a 'could not satisfy error' was missing"),
    }
}

#[rstest]
fn test_problem_packages() {
    let mut solver = StepSolver::default();

    let mut problems = solver.problem_packages();
    assert!(problems.is_empty());

    let a_package: String = "package".to_string();
    solver.increment_problem_package_count(a_package.clone());
    problems = solver.problem_packages();
    assert!(problems.len() == 1);

    solver.increment_problem_package_count(a_package.clone());
    problems = solver.problem_packages();
    assert!(problems.len() == 1);

    match problems.get(&a_package) {
        Some(count) => assert!(
            *count == 2,
            " problem package count was incorrect, it should be 2 not {count}"
        ),
        None => panic!("problem package count was missing, should have been 2"),
    };
}

/// Test that if a package is published with a two part version number, e.g.,
/// "1.0", in one repo, and the same package is published with a three part
/// version number, e.g., "1.0.0", in another repo, the solver is still
/// able to resolve either package.
#[rstest]
#[case::resolve_three_part_flavor("red", "1.0.0")]
#[case::resolve_two_part_flavor("blue", "1.0")]
#[tokio::test]
async fn test_version_number_masking(
    #[values(step_solver(), resolvo_solver())] mut solver: SolverImpl,
    #[case] color_to_solve_for: &str,
    #[case] expected_resolved_version: &str,
    #[values(RepoKind::Mem, RepoKind::Spfs, RepoKind::IndexedMem)] repo: RepoKind,
) {
    init_logging();

    let repo1 = make_repo(repo).await;
    let repo2 = make_repo(repo).await;

    let options = option_map! { "color" => "red" };
    let (s, cmpts) = make_package!(
        repo1,
        {
            "pkg": "my-pkg/1.0.0",
            "build": {"options": [{"var": "color"}]},
        },
        options
    );
    repo1.publish_package(&s, &cmpts).await.unwrap();
    tracing::info!(pkg=%spk_schema::Package::ident(&s), "published package to repo1");
    let options = option_map! { "color" => "blue" };
    let (s, cmpts) = make_package!(
        repo2,
        {
            "pkg": "my-pkg/1.0",
            "build": {"options": [{"var": "color"}]},
        },
        options
    );
    repo2.publish_package(&s, &cmpts).await.unwrap();
    tracing::info!(pkg=%spk_schema::Package::ident(&s), "published package to repo2");

    // `build_version_map` maintains a version-to-repo mapping that uses the
    // repo name, so the two repos generated here need to have different names.
    assert_ne!(
        repo1.name(),
        repo2.name(),
        "test repos must have unique names"
    );

    // This test is intended to ensure that if a repo already has content like
    // this (maybe from past/future bugs), the solver will still work. If things
    // change so my-pkg/1.0 gets published as my-pkg/1.0.0, then this test would
    // stop creating the proper setup to test this properly.
    //
    // The next section checks that the built package still has a two-part
    // version number. If that changes, then this test will need to be updated
    // so it can still create a build with a two-part version number.

    let builds = repo2
        .list_package_builds(&version_ident!("my-pkg/1.0"))
        .await
        .unwrap();
    let package = repo2.read_package(&builds[0]).await.unwrap();
    assert_eq!(package.ident().version().parts.len(), 2);

    let options = option_map! {};
    solver.update_options(options);
    solver.add_repository(Arc::clone(&repo1.repo));
    solver.add_repository(Arc::clone(&repo2.repo));
    solver.add_request(pinned_request!("my-pkg"));
    solver.add_request(
        VarRequest {
            var: opt_name!("color").to_owned(),
            value: color_to_solve_for.into(),
            description: None,
        }
        .into(),
    );

    let packages = run_and_print_resolve_for_tests(&mut solver).await.unwrap();
    assert_eq!(packages.len(), 1, "expected one resolved package");
    let resolved = packages.get("my-pkg").unwrap();
    assert_eq!(
        format!("{:#}", &resolved.spec.version()),
        expected_resolved_version
    );
    assert_ne!(resolved.spec.ident().build(), &Build::Source);
}

#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn request_for_all_component_picks_correct_version(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
    #[values("1.0.0", "2.0.0", "3.0.0")] version: &str,
) {
    // A request for :all component still controls for version compatibility

    let repo = make_repo!(
        [
            { "pkg": "mypkg/1.0.0" },
            { "pkg": "mypkg/2.0.0" },
            { "pkg": "mypkg/3.0.0" },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;
    let repo = Arc::new(repo);

    solver.add_repository(repo);
    let request_str = format!("mypkg:all/{version}");
    solver.add_request(pinned_request!(request_str));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();
    assert_resolved!(solution, "mypkg", version = version);
}

/// Verify that when solving the dependencies of a package, the build options of
/// the candidates do not factor into the selection of the candidate.
#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn build_options_not_checked_on_dependencies(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
) {
    // Suppose a platform exists
    let spi_platform_2024_1_1_1 =
        make_build!({"pkg": "spi-platform/2024.1.1.1", "compat": "x.x.a.b"});
    // And a library package targets that platform version
    let openimageio_1_2_3 = make_build!(
            {
                "pkg": "openimageio/1.2.3",
                "build": {
                    "options": [
                        { "pkg": "spi-platform/~2024.1.1.1" },
                    ],
                },
            },
            [spi_platform_2024_1_1_1]
    );
    // And an application package depends on that library package
    let my_app_4_5_6 = make_build!(
            {
                "pkg": "my-app/4.5.6",
                "build": {
                    "options": [
                        { "pkg": "openimageio" },
                    ],
                },
                "install": {
                    "requirements": [
                        { "pkg": "openimageio", "fromBuildEnv": true },
                    ],
                },
            },
            [openimageio_1_2_3]
    );
    // And a new version of the platform is published
    let spi_platform_2025_1_1_1 =
        make_build!({"pkg": "spi-platform/2025.1.1.1", "compat": "x.x.a.b"});
    let repo = make_repo!([
        spi_platform_2024_1_1_1,
        openimageio_1_2_3,
        my_app_4_5_6,
        spi_platform_2025_1_1_1,
    ]);

    let repo = wrap_repo_for_test(repo, use_index).await;

    // Then we want to solve for my-app using the new platform version.
    // Although the only build of openimageio was built using the old platform,
    // it is expected to be resolvable when using the new platform.
    let repo = Arc::new(repo);

    solver.add_repository(repo);
    // The platform version is specified as a build option rather than a request
    solver.update_options(option_map! {
        "spi-platform" => "~2025.1.1.1"
    });
    solver.add_request(pinned_request!("my-app"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();
    assert_resolved!(solution, "my-app", "4.5.6");
    assert_resolved!(solution, "openimageio", "1.2.3");
}

/// An install.requirements of a global var should be present in the Solution
/// Any var install.requirements of packages in the Solution should be present
/// in the Solution's options.
#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn install_requirement_vars_found_in_solution(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] use_index: bool,
    // test both non-namespaced and namespaced var names
    #[values(opt_name!("varname"), opt_name!("pkg.varname"))] var_name: &OptName,
) {
    let repo = make_repo!(
        [
            {
                "pkg": "mypkg/1.0.0",
                "install": {
                    "requirements": [{"var": format!("{var_name}/value")}]
                }
            },
        ]
    );
    let repo = wrap_repo_for_test(repo, use_index).await;
    let repo = Arc::new(repo);

    solver.add_repository(repo);
    solver.add_request(pinned_request!("mypkg"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();
    assert!(
        solution.options().get(var_name) == Some(&"value".to_string()),
        "expected {var_name}/value to be in solution options, got: {:#?}",
        solution.options()
    );
}

/// Build-environment var options with assigned values should appear in the
/// resulting Solution options.
#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn build_environment_var_options_found_in_solution(#[case] mut solver: SolverImpl) {
    let recipe = recipe!({
        "pkg": "simple/1.2.3",
        "api": "v0/package",
        "build": {
            "options": [{"var": "my_var/true"}],
        },
    });

    solver.configure_for_build_environment(&recipe).unwrap();

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();
    assert!(
        solution.options().get(opt_name!("my_var")) == Some(&"true".to_string()),
        "expected my_var/true to be in solution options, got: {:#?}",
        solution.options()
    );
}

/// Returns the name of the repository a resolved package was taken from.
fn source_repo_name(solution: &Solution, pkg: &str) -> String {
    match &solution
        .get(pkg)
        .expect("expected package to be in solution")
        .source
    {
        PackageSource::Repository { repo, .. } => repo.name().to_string(),
        _ => panic!("expected pkg to have a repo source"),
    }
}

/// A request that names a repository must be satisfied from that repository,
/// even when another enabled repository has the same (or a better) build.
#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_request_repo_name_is_respected(
    #[case] mut solver: SolverImpl,
    #[values(true, false)] named_is_first: bool,
    #[values("my-pkg", "my-pkg/=1.0.0")] request: &str,
) {
    let repo_a = make_repo!([{"pkg": "my-pkg/1.0.0"}]);
    let repo_b = make_repo!([{"pkg": "my-pkg/1.0.0"}, {"pkg": "my-pkg/2.0.0"}]);
    let name_a = repo_a.name().to_string();

    // Vary the add order so the result doesn't depend on repo order.
    let repos = if named_is_first {
        [repo_a, repo_b]
    } else {
        [repo_b, repo_a]
    };
    for repo in repos {
        solver.add_repository(Arc::new(repo));
    }
    let request = format!("{name_a}/{request}");
    solver.add_request(pinned_request!(request));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();
    assert_resolved!(solution, "my-pkg", "1.0.0");
    assert_eq!(source_repo_name(&solution, "my-pkg"), name_a);
}

/// A request that names a repository that does not have the package must
/// fail instead of falling back to another repository.
#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_request_repo_name_without_package_fails(#[case] mut solver: SolverImpl) {
    let repo_a = make_repo!([{"pkg": "other/1.0.0"}]);
    let repo_b = make_repo!([{"pkg": "my-pkg/1.0.0"}]);
    let name_a = repo_a.name().to_string();

    solver.add_repository(Arc::new(repo_a));
    solver.add_repository(Arc::new(repo_b));
    let request = format!("{name_a}/my-pkg");
    solver.add_request(pinned_request!(request));

    let result = run_and_print_resolve_for_tests(&mut solver).await;
    assert!(
        result.is_err(),
        "request for a package in the wrong repo should not resolve"
    );
}

/// A repository name in a request for a dependency is also respected.
#[rstest]
#[case::step(step_solver())]
#[case::resolvo(resolvo_solver())]
#[tokio::test]
async fn test_solver_dependency_repo_name_is_respected(#[case] mut solver: SolverImpl) {
    let repo_a = make_repo!([{"pkg": "dep/1.0.0"}]);
    let repo_b = make_repo!([
        {"pkg": "dep/1.0.0"},
        {"pkg": "dep/2.0.0"},
    ]);
    let name_a = repo_a.name().to_string();
    let repo_c = make_repo!([{
        "pkg": "top/1.0.0",
        "install": {"requirements": [{"pkg": format!("{name_a}/dep")}]},
    }]);

    solver.add_repository(Arc::new(repo_b));
    solver.add_repository(Arc::new(repo_a));
    solver.add_repository(Arc::new(repo_c));
    solver.add_request(pinned_request!("top"));

    let solution = run_and_print_resolve_for_tests(&mut solver).await.unwrap();
    assert_resolved!(solution, "dep", "1.0.0");
    assert_eq!(source_repo_name(&solution, "dep"), name_a);
}
