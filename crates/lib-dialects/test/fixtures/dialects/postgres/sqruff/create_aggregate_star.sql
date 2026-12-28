CREATE AGGREGATE s.row_total (*) (SFUNC = add_one, STYPE = int, INITCOND = '0');
