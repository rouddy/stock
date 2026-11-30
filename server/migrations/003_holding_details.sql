-- 보유 종목 상세 정보 추가: 매입단가, 매입금액, 평가손익, 수익률
-- 증권사 export 엑셀에 포함된 상세 평가 데이터를 보존한다.
ALTER TABLE holdings ADD COLUMN cost_basis REAL;
ALTER TABLE holdings ADD COLUMN purchase_amount REAL;
ALTER TABLE holdings ADD COLUMN unrealized_gain REAL;
ALTER TABLE holdings ADD COLUMN return_rate REAL;
