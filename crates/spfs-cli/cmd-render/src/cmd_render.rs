// Copyright (c) Contributors to the SPK project.
// SPDX-License-Identifier: Apache-2.0
// https://github.com/spkenv/spk

use std::io::Write;

use clap::Parser;
use clap::builder::TypedValueParser;
use miette::{Context, IntoDiagnostic, Result};
use spfs::prelude::*;
use spfs::storage::fallback::FallbackProxy;
use spfs::{Error, RenderResult, graph};
use spfs_cli_common::{self as cli, CommandName, HasRepositoryArgs};
use strum::VariantNames;

cli::main!(CmdRender);

#[derive(Debug, Parser)]
pub struct CmdRender {
    #[clap(flatten)]
    sync: cli::Sync,
    #[clap(flatten)]
    render: cli::Render,
    #[clap(flatten)]
    logging: cli::Logging,

    /// Allow re-rendering when the target directory is not empty
    #[clap(long = "allow-existing")]
    allow_existing: bool,

    /// The strategy to use when rendering. Defaults to `Copy` when
    /// using a local directory and `HardLink` for the repository.
    #[clap(
        long,
        value_parser = clap::builder::PossibleValuesParser::new(spfs::storage::fs::CliRenderType::VARIANTS)
            .map(|s| s.parse::<spfs::storage::fs::CliRenderType>().unwrap())
    )]
    strategy: Option<spfs::storage::fs::CliRenderType>,

    /// The tag or digest of what to render, use a '+' to join multiple layers
    reference: String,

    /// Alternate path to render the manifest into (defaults to the local repository)
    target: Option<std::path::PathBuf>,
}

impl HasRepositoryArgs for CmdRender {}

impl CommandName for CmdRender {
    fn command_name(&self) -> &'static str {
        "render"
    }
}

impl CmdRender {
    pub async fn run(&mut self, config: &spfs::Config) -> Result<i32> {
        let mut env_spec = spfs::tracking::EnvSpec::parse(&self.reference)?;
        let (repo, origin, remotes) = tokio::try_join!(
            config.get_opened_local_repository(),
            config.try_get_remote("origin"),
            config.list_remotes()
        )?;

        if let Some(origin) = origin {
            let handle = repo.clone().into();
            env_spec = self
                .sync
                .get_syncer(&origin, &handle)
                .sync_env(env_spec)
                .await?
                .env;
        }

        // Use PayloadFallback to repair any missing payloads found in the
        // local repository by copying from any of the configure remotes.
        let fallback = FallbackProxy::new(
            repo, remotes,
            // preserve original behavior of not looking for tags in the secondary
            // repos
            false,
        );

        let rendered = match &self.target {
            Some(target) => self.render_to_dir(fallback, env_spec, target).await?,
            None => self.render_to_repo(fallback, env_spec).await?,
        };

        tracing::debug!("render(s) completed successfully");
        // `println!` panics if stdout is closed (eg: the reader hit Ctrl+C), so
        // write explicitly and treat a broken pipe as the end of the output.
        match writeln!(std::io::stdout(), "{}", serde_json::json!(rendered)) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::BrokenPipe => {
                tracing::debug!("stdout closed before the render result was written");
            }
            Err(err) => {
                return Err(err)
                    .into_diagnostic()
                    .wrap_err("Failed to write result");
            }
        }

        Ok(0)
    }

    async fn render_to_dir(
        &self,
        repo: FallbackProxy,
        env_spec: spfs::tracking::EnvSpec,
        target: &std::path::Path,
    ) -> Result<RenderResult> {
        tokio::fs::create_dir_all(&target)
            .await
            .map_err(|err| Error::RuntimeWriteError(target.to_owned(), err))?;
        let target_dir = tokio::task::block_in_place(|| dunce::canonicalize(target))
            .map_err(|err| Error::InvalidPath(target.to_owned(), err))?;
        if tokio::fs::read_dir(&target_dir)
            .await
            .map_err(|err| Error::RuntimeReadError(target_dir.clone(), err))?
            .next_entry()
            .await
            .map_err(|err| Error::RuntimeReadError(target_dir.clone(), err))?
            .is_some()
            && !self.allow_existing
        {
            miette::bail!("Directory is not empty {}", target_dir.display());
        }
        tracing::info!("rendering into {}", target_dir.display());

        let console_render_reporter = spfs::storage::fs::ConsoleRenderReporter::default();
        let render_summary_reporter = spfs::storage::fs::RenderSummaryReporter::default();

        let renderer = self.render.get_renderer(
            &repo,
            spfs::storage::fs::MultiReporter::new([
                &console_render_reporter as &dyn spfs::storage::fs::RenderReporter,
                &render_summary_reporter as &dyn spfs::storage::fs::RenderReporter,
            ]),
        );
        renderer
            .render_into_directory(
                env_spec,
                &target_dir,
                self.strategy
                    .map(Into::into)
                    .unwrap_or(spfs::storage::fs::RenderType::Copy),
            )
            .await?;
        Ok(RenderResult {
            paths_rendered: vec![target_dir],
            render_summary: render_summary_reporter.into_summary(),
        })
    }

    async fn render_to_repo(
        &self,
        repo: FallbackProxy,
        env_spec: spfs::tracking::EnvSpec,
    ) -> Result<RenderResult> {
        let mut stack = graph::Stack::default();
        for env_item in env_spec.iter() {
            let env_item = env_item.to_string();
            let digest = repo
                .resolve_ref(env_item.as_ref())
                .await
                .wrap_err_with(|| format!("resolve ref '{env_item}'"))?;
            stack.push(digest);
        }

        let layers = spfs::resolve_stack_to_layers_with_repo(&stack, &repo)
            .await
            .wrap_err("resolve stack to layers")?;

        let console_render_reporter = spfs::storage::fs::ConsoleRenderReporter::default();
        let render_summary_reporter = spfs::storage::fs::RenderSummaryReporter::default();

        let renderer = self.render.get_renderer(
            &repo,
            spfs::storage::fs::MultiReporter::new([
                &console_render_reporter as &dyn spfs::storage::fs::RenderReporter,
                &render_summary_reporter as &dyn spfs::storage::fs::RenderReporter,
            ]),
        );
        let stack = layers
            .into_iter()
            .filter_map(|l| l.manifest().copied())
            .collect();
        tracing::trace!("stack: {:?}", stack);
        renderer
            .render(&stack, self.strategy.map(Into::into))
            .await
            .map(|paths_rendered| RenderResult {
                paths_rendered,
                render_summary: render_summary_reporter.into_summary(),
            })
            .map_err(Into::<miette::Error>::into)
            .wrap_err("render layers")
    }
}
