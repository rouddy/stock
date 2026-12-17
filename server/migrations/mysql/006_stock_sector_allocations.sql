CREATE TABLE IF NOT EXISTS portfolio_stock_sector_allocations (
    portfolio_id BIGINT NOT NULL,
    stock_id BIGINT NOT NULL,
    sector_id BIGINT NOT NULL,
    weight DOUBLE NOT NULL CHECK (weight > 0 AND weight <= 100),
    PRIMARY KEY (portfolio_id, stock_id, sector_id),
    FOREIGN KEY (portfolio_id, stock_id) REFERENCES portfolio_stocks(portfolio_id, id) ON DELETE CASCADE,
    FOREIGN KEY (portfolio_id, sector_id) REFERENCES portfolio_sectors(portfolio_id, id)
) ENGINE=InnoDB;

ALTER TABLE portfolio_sector_changes ADD COLUMN allocation_details LONGTEXT;
