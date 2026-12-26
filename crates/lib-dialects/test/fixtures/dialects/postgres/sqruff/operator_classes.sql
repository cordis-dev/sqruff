CREATE ACCESS METHOD m TYPE INDEX HANDLER m_handler;
CREATE OPERATOR FAMILY s.fam USING btree;
CREATE OPERATOR CLASS s.ops DEFAULT FOR TYPE s.point USING btree FAMILY s.fam AS
    OPERATOR 1 <,
    OPERATOR 2 <=,
    OPERATOR 3 = (s.point, s.point),
    OPERATOR 15 <-> (s.point, s.point) FOR ORDER BY float_ops,
    FUNCTION 1 s.compare(s.point, s.point),
    STORAGE s.box;
ALTER OPERATOR FAMILY s.fam USING btree ADD OPERATOR 1 < (int4, int8), FUNCTION 1 cmp(int4, int8);
CREATE OPERATOR <-> (LEFTARG = s.point, RIGHTARG = s.point, PROCEDURE = s.distance, COMMUTATOR = '<->');
ALTER OPERATOR FAMILY s.fam USING btree DROP OPERATOR 1 (int4, int8), FUNCTION 1 (int4, int8);
ALTER OPERATOR FAMILY s.fam USING btree RENAME TO other;
ALTER OPERATOR FAMILY s.fam USING btree OWNER TO CURRENT_USER;
ALTER OPERATOR FAMILY s.fam USING btree SET SCHEMA public;
