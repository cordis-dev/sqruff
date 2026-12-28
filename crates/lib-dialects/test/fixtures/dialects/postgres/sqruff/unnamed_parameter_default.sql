CREATE FUNCTION f(int, bool DEFAULT true) RETURNS text AS 'x', 'f' LANGUAGE c;
CREATE FUNCTION f(text, text DEFAULT 'NFC') RETURNS text LANGUAGE internal AS 'f';
CREATE FUNCTION f(IN int = 1, numeric(10, 2) DEFAULT 0, int[] DEFAULT '{}') RETURNS text LANGUAGE internal AS 'f';
CREATE FUNCTION f(a int, b double precision DEFAULT 1.5) RETURNS text LANGUAGE internal AS 'f';
