CREATE TABLE portfolio_stock_sector_allocations (
    portfolio_id INTEGER NOT NULL,
    stock_id INTEGER NOT NULL,
    sector_id INTEGER NOT NULL,
    weight REAL NOT NULL CHECK (weight > 0 AND weight <= 100),
    PRIMARY KEY (portfolio_id, stock_id, sector_id),
    FOREIGN KEY (portfolio_id, stock_id) REFERENCES portfolio_stocks(portfolio_id, id) ON DELETE CASCADE,
    FOREIGN KEY (portfolio_id, sector_id) REFERENCES portfolio_sectors(portfolio_id, id)
);
CREATE INDEX portfolio_stock_sector_allocations_sector ON portfolio_stock_sector_allocations(portfolio_id, sector_id);

ALTER TABLE portfolio_sector_changes ADD COLUMN allocation_details TEXT;
