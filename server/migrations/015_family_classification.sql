-- 기존 관심종목과 관리자가 저장한 전략은 모두 유지한다.
ALTER TABLE portfolio_stocks ADD COLUMN family_only BOOLEAN NOT NULL DEFAULT FALSE CHECK (family_only IN (0,1));
