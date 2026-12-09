//! A database connection or transaction with the ID of the portfolio it serves.
use anyhow::{Context, Result, ensure};
use sea_orm::{
    ConnectionTrait, DatabaseConnection, DatabaseTransaction, Statement, TransactionTrait,
};

pub const DEFAULT_PORTFOLIO_ID: i64 = 0;

#[derive(Clone)]
pub struct PortfolioDb<C = DatabaseConnection> {
    pub conn: C,
    pub id: i64,
}

#[derive(Clone, Copy)]
pub enum LocalId {
    Account,
    Stock,
    Holding,
    Sector,
    SectorGroup,
    SectorChange,
}

impl LocalId {
    pub const fn sequence(self) -> &'static str {
        match self {
            Self::Account => "account_seq",
            Self::Stock => "stock_seq",
            Self::Holding => "holding_seq",
            Self::Sector => "sector_seq",
            Self::SectorGroup => "sector_group_seq",
            Self::SectorChange => "sector_change_seq",
        }
    }
}

impl<C: ConnectionTrait> PortfolioDb<C> {
    pub fn new(conn: C, id: i64) -> Self {
        Self { conn, id }
    }

    pub fn statement(&self, sql: &str) -> Statement {
        Statement::from_sql_and_values(self.conn.get_database_backend(), sql, [self.id.into()])
    }
}

impl PortfolioDb {
    pub fn default_portfolio(conn: DatabaseConnection) -> Self {
        Self::new(conn, DEFAULT_PORTFOLIO_ID)
    }

    pub async fn begin(&self) -> Result<PortfolioDb<DatabaseTransaction>> {
        Ok(PortfolioDb::new(self.conn.begin().await?, self.id))
    }

    pub async fn begin_write(&self) -> Result<PortfolioDb<DatabaseTransaction>> {
        let txn = self.begin().await?;
        // Take the write lock before reading data that this transaction will update.
        txn.conn
            .execute_raw(txn.statement("UPDATE portfolios SET id=id WHERE id=?"))
            .await?;
        Ok(txn)
    }
}

impl PortfolioDb<DatabaseTransaction> {
    pub async fn next_id(&self, kind: LocalId) -> Result<i64> {
        let seq = kind.sequence();
        self.conn
            .execute_raw(self.statement(&format!("UPDATE portfolios SET {seq}={seq}+1 WHERE id=?")))
            .await?;
        self.conn
            .query_one_raw(self.statement(&format!("SELECT {seq} FROM portfolios WHERE id=?")))
            .await?
            .context("원장이 없습니다")?
            .try_get_by_index(0)
            .map_err(Into::into)
    }

    pub async fn commit(self) -> Result<()> {
        Ok(self.conn.commit().await?)
    }

    pub async fn rollback(self) -> Result<()> {
        Ok(self.conn.rollback().await?)
    }
}

pub(crate) async fn initialize(db: &impl ConnectionTrait, portfolio_id: i64) -> Result<()> {
    let single =
        |sql| Statement::from_sql_and_values(db.get_database_backend(), sql, [portfolio_id.into()]);
    db.execute_raw(single(
        "INSERT INTO portfolio_settings (portfolio_id) VALUES (?)",
    ))
    .await?;
    db.execute_raw(single(
        "INSERT INTO portfolio_fx_rates (portfolio_id,currency,rate) VALUES (?,'KRW',1)",
    ))
    .await?;
    let statement = Statement::from_sql_and_values(
        db.get_database_backend(),
        "INSERT INTO portfolio_asset_classes (portfolio_id,code,name,sort_order) VALUES
        (?,'equity','주식 위험자산',1),(?,'cash','현금',2),(?,'bond','채권',4)",
        [
            portfolio_id.into(),
            portfolio_id.into(),
            portfolio_id.into(),
        ],
    );
    db.execute_raw(statement).await?;
    if portfolio_id == DEFAULT_PORTFOLIO_ID {
        db.execute_raw(single(
            "INSERT INTO portfolio_asset_classes (portfolio_id,code,name,sort_order) VALUES (?,'gold','금',3)"
        )).await?;
    }
    Ok(())
}

pub(crate) async fn register(txn: &DatabaseTransaction, user_id: i64, legacy: bool) -> Result<()> {
    let backend = txn.get_database_backend();
    let state = txn
        .query_one_raw(Statement::from_sql_and_values(
            backend,
            "SELECT id FROM portfolios WHERE user_id=?",
            [user_id.into()],
        ))
        .await?;
    if state.is_some() {
        return Ok(());
    }
    if legacy {
        let updated = txn
            .execute_raw(Statement::from_sql_and_values(
                backend,
                "UPDATE portfolios SET user_id=? WHERE id=0 AND user_id IS NULL",
                [user_id.into()],
            ))
            .await?;
        ensure!(
            updated.rows_affected() == 1,
            "기본 원장 소유자를 연결할 수 없습니다"
        );
    } else {
        insert_personal(txn, user_id).await?;
        initialize(txn, user_id).await?;
    }
    Ok(())
}

pub(crate) async fn insert_personal(txn: &DatabaseTransaction, user_id: i64) -> Result<()> {
    txn.execute_raw(Statement::from_sql_and_values(
        txn.get_database_backend(),
        "INSERT INTO portfolios (id,user_id) VALUES (?,?)",
        [user_id.into(), user_id.into()],
    ))
    .await?;
    Ok(())
}
