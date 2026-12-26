CREATE TABLE t (id INTEGER, left INTEGER);
SELECT id, left FROM t;
UPDATE t SET left = ?, id = 1;
