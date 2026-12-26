-- 기존 연결은 개인 원장에만 접근하며, 승인 시 선택한 권한은 갱신 후에도 그대로 유지한다.
ALTER TABLE mcp_tokens ADD COLUMN family_read BOOLEAN NOT NULL DEFAULT FALSE CHECK (family_read IN (0,1));
ALTER TABLE mcp_oauth_requests ADD COLUMN family_read BOOLEAN NOT NULL DEFAULT FALSE CHECK (family_read IN (0,1));
ALTER TABLE mcp_oauth_tokens ADD COLUMN family_read BOOLEAN NOT NULL DEFAULT FALSE CHECK (family_read IN (0,1));
