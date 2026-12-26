CREATE TABLE t (desc TEXT, asc INT, conflict BOOLEAN, PRIMARY KEY (asc DESC));
SELECT desc FROM t ORDER BY desc DESC, asc ASC;
