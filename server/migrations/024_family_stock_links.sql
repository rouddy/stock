-- 개인 원장에서 분류한 미확인 가족 종목은 합산 조회의 구성원·원본 ID에만 다시 적용한다.
CREATE TABLE portfolio_family_stock_links (
    portfolio_id INTEGER NOT NULL,
    stock_id INTEGER NOT NULL,
    member_stock_id INTEGER NOT NULL CHECK (member_stock_id < 0),
    PRIMARY KEY (portfolio_id,stock_id),
    UNIQUE (portfolio_id,member_stock_id),
    FOREIGN KEY (portfolio_id,stock_id) REFERENCES portfolio_stocks(portfolio_id,id) ON DELETE CASCADE
);
