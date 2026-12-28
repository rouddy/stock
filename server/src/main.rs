//! 가족 포트폴리오 비중/목표 관리 서버.
//!
//! 사용법:
//!   stock-portfolio [serve]        웹 대시보드 + GraphQL API + MCP(HTTP /mcp) 서버 실행
//!   stock-portfolio mcp            MCP stdio 서버 실행 (Claude Desktop 등)
//!   stock-portfolio seed [--force] example 문서 기준 초기 데이터 입력
//!   stock-portfolio schema         GraphQL 스키마(SDL) 출력
//! 공통 옵션:
//!   --db <path>                    SQLite 파일 경로 또는 MySQL URL (Rocket.toml의 database_path 대신 사용)

mod allocation_plan;
mod auth;
mod integrations;
mod db;
mod db_merge;
mod entity;
mod envelope;
mod family;
mod graphql;
mod kb;
mod mcp;
mod mcp_auth_log;
mod mcp_oauth;
mod model;
mod ops;
mod portfolio_db;
mod research;
mod seed;
mod strategy_templates;
mod stock_catalog;
mod stock_listings;
mod stock_mappings;
mod stock_review;
mod summary;
mod web;
mod xlsx_import;

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Result, anyhow, bail};
use rocket::figment::Figment;
use sea_orm::{ColumnTrait, EntityTrait, PaginatorTrait, QueryFilter};

use crate::entity::holding;
use crate::portfolio_db::PortfolioDb;
use crate::web::AppConfig;

const USAGE: &str = "\
stock-portfolio — 가족 포트폴리오 비중/목표 관리 서버

사용법:
  stock-portfolio [serve]          웹 대시보드 + GraphQL API(/api/graphql) + MCP(HTTP /mcp) 서버 실행
  stock-portfolio mcp              MCP stdio 서버 실행 (Claude Desktop/Claude Code 등)
  stock-portfolio seed [--force]   example 문서(2026-11-06 기준) 데이터로 초기화
  stock-portfolio import <path..>  증권사 잔고 파일 가져오기 (XLSX, XLS, CSV)
  stock-portfolio schema           GraphQL 스키마(SDL) 출력

옵션:
  --db <path>       SQLite 파일 경로 또는 MySQL URL (기본: Rocket.toml의 database_path)
  --user <email>    mcp·seed·import에 사용할 개인 원장 (생략 시 기본 원장)
  --family-read     mcp --user 연결에서 가족 전체 수량과 요약 조회 허용
  --force           seed 시 기존 데이터를 지우고 다시 입력
  --account <num>   계좌번호 지정 (엑셀 내에 계좌번호가 없을 때 사용)
  --company <name>  증권회사 이름 지정 (자동 인식 대신 지정할 때 사용)
";

struct Cli {
    command: String,
    db: Option<PathBuf>,
    user: Option<String>,
    family_read: bool,
    force: bool,
    paths: Vec<PathBuf>,
    account: Option<String>,
    company: Option<String>,
}

fn parse_cli() -> Result<Cli> {
    let mut command = None;
    let mut db = None;
    let mut user = None;
    let mut family_read = false;
    let mut force = false;
    let mut paths = Vec::new();
    let mut account = None;
    let mut company = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--db" => db = Some(PathBuf::from(args.next().ok_or_else(|| anyhow!("--db 뒤에 경로가 필요합니다"))?)),
            "--user" => user = Some(args.next().ok_or_else(|| anyhow!("--user 뒤에 이메일이 필요합니다"))?),
            "--family-read" => family_read = true,
            "--force" => force = true,
            "--account" => account = Some(args.next().ok_or_else(|| anyhow!("--account 뒤에 계좌번호가 필요합니다"))?),
            "--company" => company = Some(args.next().ok_or_else(|| anyhow!("--company 뒤에 회사명이 필요합니다"))?),
            "-h" | "--help" => command = Some("help".to_string()),
            other if other.starts_with('-') => bail!("알 수 없는 옵션: {other}"),
            other if command.is_none() => command = Some(other.to_string()),
            other => paths.push(PathBuf::from(other)),
        }
    }
    Ok(Cli {
        command: command.unwrap_or_else(|| "serve".into()),
        db,
        user,
        family_read,
        force,
        paths,
        account,
        company,
    })
}

fn load_config(db_override: Option<PathBuf>) -> Result<(Figment, AppConfig)> {
    let mut figment = rocket::Config::figment();
    if let Some(path) = db_override {
        figment = figment.merge(("database_path", path));
    }
    let config: AppConfig = figment.extract().map_err(|e| anyhow!("설정 읽기 실패: {e}"))?;
    Ok((figment, config))
}

async fn holding_count(db: &PortfolioDb) -> Result<u64> {
    Ok(holding::Entity::find().filter(holding::Column::PortfolioId.eq(db.id)).count(&db.conn).await?)
}

async fn run(cli: Cli) -> Result<()> {
    if cli.user.is_some() && !matches!(cli.command.as_str(), "mcp" | "seed" | "import" | "import-xlsx") {
        bail!("--user는 mcp, seed, import에서 사용할 수 있습니다");
    }
    if cli.family_read && (cli.command != "mcp" || cli.user.is_none()) {
        bail!("--family-read는 mcp --user <email>과 함께 사용하세요");
    }
    match cli.command.as_str() {
        "help" => {
            print!("{USAGE}");
            Ok(())
        }
        "schema" => {
            print!("{}", graphql::sdl());
            Ok(())
        }
        "integration-worker" => integrations::serve().await,
        "serve" => {
            let (figment, config) = load_config(cli.db)?;
            let db = config.database_path.connect().await?;
            envelope::migrate(&db, &config).await?;
            eprintln!("[db] {}", config.database_path);
            if holding_count(&PortfolioDb::default_portfolio(db.clone())).await? == 0 {
                eprintln!("[db] 종목이 없습니다. `stock-portfolio seed` 로 예제 데이터를 넣을 수 있습니다.");
            }
            web::build(figment, config, db)
                .launch()
                .await
                .map(|_| ())
                .map_err(|e| anyhow!("서버 실행 실패: {e}"))
        }
        "mcp" => {
            let (_, config) = load_config(cli.db)?;
            let db = config.database_path.connect().await?;
            eprintln!("[db] {}", config.database_path);
            let store = family::open_cli(&config, db, cli.user.as_deref()).await?;
            mcp::run_stdio(&store.db, &store.kb, cli.family_read).await
        }
        "seed" => {
            let (_, config) = load_config(cli.db)?;
            let db = config.database_path.connect().await?;
            let store = family::open_cli(&config, db, cli.user.as_deref()).await?;
            seed::seed_example(&store.db, cli.force).await?;
            println!(
                "예제 데이터 입력 완료: {} ({}개 종목)",
                config.database_path,
                holding_count(&store.db).await?
            );
            Ok(())
        }
        "import" | "import-xlsx" => {
            let (_, config) = load_config(cli.db)?;
            let db = config.database_path.connect().await?;
            let store = family::open_cli(&config, db, cli.user.as_deref()).await?;
            if cli.paths.is_empty() {
                bail!("가져올 잔고 파일(.xlsx, .xls, .csv) 또는 디렉터리 경로를 지정하세요.\n예: stock-portfolio import example/KB증권.csv");
            }

            let mut files_to_import = Vec::new();
            for p in &cli.paths {
                if p.is_dir() {
                    for entry in std::fs::read_dir(p)? {
                        let path = entry?.path();
                        if path.is_file() && xlsx_import::is_import_file(&path) {
                            files_to_import.push(path);
                        }
                    }
                } else if p.is_file() {
                    files_to_import.push(p.clone());
                } else {
                    bail!("파일을 찾을 수 없습니다: {}", p.display());
                }
            }
            files_to_import.sort();

            if files_to_import.is_empty() {
                bail!("가져올 잔고 파일(.xlsx, .xls, .csv)이 없습니다");
            }

            for file in files_to_import {
                println!("==> 엑셀 가져오는 중: {}", file.display());
                let opts = xlsx_import::ImportOptions {
                    preview_id: None,
                    account_number: cli.account.as_deref(),
                    company: cli.company.as_deref(),
                    dry_run: false,
                    allow_new_account: true,
                    valuation_date: None,
                    fx_rates: None,
                };
                let res = xlsx_import::import_file(&store.db, &file, &opts).await?;

                println!("  [서식: {}]", res.broker_format);
                for acc in res.accounts {
                    println!(
                        "  계좌: {} {} ({}) — 총 {}개 종목 (신규 {}, 갱신 {}, 삭제 {})",
                        acc.company, acc.account_number, acc.account_type, acc.total, acc.inserted, acc.updated, acc.deleted
                    );
                    for h in acc.holdings {
                        println!("    • {h}");
                    }
                }
                for w in res.warnings {
                    eprintln!("  [주의] {w}");
                }
            }
            println!("가져오기 완료! 총 보유 종목 수: {}", holding_count(&store.db).await?);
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
