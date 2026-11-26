//! 가족 포트폴리오 비중/목표 관리 서버.
//!
//! 사용법:
//!   stock-portfolio [serve]        웹 대시보드 + GraphQL API + MCP(HTTP /mcp) 서버 실행
//!   stock-portfolio mcp            MCP stdio 서버 실행 (Claude Desktop 등)
//!   stock-portfolio seed [--force] example 문서 기준 초기 데이터 입력
//!   stock-portfolio schema         GraphQL 스키마(SDL) 출력
//! 공통 옵션:
//!   --db <path>                    SQLite 파일 경로 (Rocket.toml의 database_path 대신 사용)

mod db;
mod entity;
mod graphql;
mod mcp;
mod model;
mod ops;
mod seed;
mod summary;
mod web;

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Result, anyhow, bail};
use rocket::figment::Figment;
use sea_orm::{DatabaseConnection, EntityTrait, PaginatorTrait};

use crate::entity::holding;
use crate::web::AppConfig;

const USAGE: &str = "\
stock-portfolio — 가족 포트폴리오 비중/목표 관리 서버

사용법:
  stock-portfolio [serve]          웹 대시보드 + GraphQL API(/api/graphql) + MCP(HTTP /mcp) 서버 실행
  stock-portfolio mcp              MCP stdio 서버 실행 (Claude Desktop/Claude Code 등)
  stock-portfolio seed [--force]   example 문서(2026-11-06 기준) 데이터로 초기화
  stock-portfolio schema           GraphQL 스키마(SDL) 출력

옵션:
  --db <path>   SQLite 파일 경로 (기본: Rocket.toml의 database_path)
  --force       seed 시 기존 데이터를 지우고 다시 입력
";

struct Cli {
    command: String,
    db: Option<PathBuf>,
    force: bool,
}

fn parse_cli() -> Result<Cli> {
    let mut command = None;
    let mut db = None;
    let mut force = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--db" => db = Some(PathBuf::from(args.next().ok_or_else(|| anyhow!("--db 뒤에 경로가 필요합니다"))?)),
            "--force" => force = true,
            "-h" | "--help" => command = Some("help".to_string()),
            other if other.starts_with('-') => bail!("알 수 없는 옵션: {other}"),
            other if command.is_none() => command = Some(other.to_string()),
            other => bail!("인자가 너무 많습니다: {other}"),
        }
    }
    Ok(Cli { command: command.unwrap_or_else(|| "serve".into()), db, force })
}

fn load_config(db_override: Option<PathBuf>) -> Result<(Figment, AppConfig)> {
    let mut figment = rocket::Config::figment();
    if let Some(path) = db_override {
        figment = figment.merge(("database_path", path));
    }
    let config: AppConfig = figment.extract().map_err(|e| anyhow!("설정 읽기 실패: {e}"))?;
    Ok((figment, config))
}

async fn holding_count(db: &DatabaseConnection) -> Result<u64> {
    Ok(holding::Entity::find().count(db).await?)
}

async fn run(cli: Cli) -> Result<()> {
    match cli.command.as_str() {
        "help" => {
            print!("{USAGE}");
            Ok(())
        }
        "schema" => {
            print!("{}", graphql::sdl());
            Ok(())
        }
        "serve" => {
            let (figment, config) = load_config(cli.db)?;
            let db = db::connect(&config.database_path).await?;
            eprintln!("[db] {}", config.database_path.display());
            if holding_count(&db).await? == 0 {
                eprintln!("[db] 종목이 없습니다. `stock-portfolio seed` 로 예제 데이터를 넣을 수 있습니다.");
            }
            if config.mcp_token.as_deref().is_none_or(str::is_empty) {
                eprintln!("[mcp] mcp_token 미설정 — /mcp 는 인증 없이 열려 있습니다 (로컬 전용으로 사용하세요)");
            }
            web::build(figment, config, db)
                .launch()
                .await
                .map(|_| ())
                .map_err(|e| anyhow!("서버 실행 실패: {e}"))
        }
        "mcp" => {
            let (_, config) = load_config(cli.db)?;
            let db = db::connect(&config.database_path).await?;
            eprintln!("[db] {}", config.database_path.display());
            mcp::run_stdio(&db).await
        }
        "seed" => {
            let (_, config) = load_config(cli.db)?;
            let db = db::connect(&config.database_path).await?;
            seed::seed_example(&db, cli.force).await?;
            println!(
                "예제 데이터 입력 완료: {} ({}개 종목)",
                config.database_path.display(),
                holding_count(&db).await?
            );
            Ok(())
        }
        other => bail!("알 수 없는 명령: {other}\n\n{USAGE}"),
    }
}

#[rocket::main]
async fn main() -> ExitCode {
    let result = match parse_cli() {
        Ok(cli) => run(cli).await,
        Err(e) => Err(e),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("오류: {e:#}");
            ExitCode::FAILURE
        }
    }
}
