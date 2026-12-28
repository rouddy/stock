ALTER TABLE portfolio_stocks
    ADD COLUMN parent_id BIGINT NULL,
    ADD COLUMN display_name VARCHAR(255) NULL,
    ADD INDEX portfolio_stocks_parent (portfolio_id, parent_id),
    ADD CONSTRAINT portfolio_stocks_parent_fk FOREIGN KEY (portfolio_id, parent_id)
        REFERENCES portfolio_stocks (portfolio_id, id),
    ADD CHECK
        (parent_id IS NULL OR (parent_id <> id AND symbol IS NULL AND NOT family_only)),
    ADD CHECK
        (display_name IS NULL OR symbol IS NOT NULL);

ALTER TABLE portfolio_holdings ADD COLUMN api_provider VARCHAR(24) NULL;
