-- 탭 순서대로 나열한 상장 ETF 코드의 JSON 배열
ALTER TABLE portfolio_sectors ADD COLUMN benchmark_etfs TEXT NOT NULL DEFAULT ('[]');
