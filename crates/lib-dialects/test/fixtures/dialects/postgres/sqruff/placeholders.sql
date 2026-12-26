SELECT a FROM t WHERE b = ? AND c IN (?, ?) LIMIT ?;
SELECT a FROM t WHERE b ?? 'x' AND c ??| ARRAY['y'];
INSERT INTO t (a) VALUES (?);
SELECT a FROM t WHERE b LIKE '%'||?||'%' AND c ?| d;
