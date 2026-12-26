SET VERIFY OFF
set serveroutput on;
WHENEVER SQLERROR EXIT FAILURE
EXEC a.b(1, -
  2)
SELECT 1 FROM dual;
BEGIN
  EXECUTE IMMEDIATE 'x';
  EXECUTE IMMEDIATE(y);
END;
/
SPOOL OFF
UPDATE t
SET verify = 1;
SET SCAN OFF;
CREATE TABLE a (b INT)
/
SPOOL OFF
DECLARE
  quit BOOLEAN := FALSE;
  conn utl_smtp.connection :=
    utl_smtp.open_connection('h');
BEGIN
  define := 1 +
    2;
  quit := TRUE;
END;
/
QUIT SUCCESS
