CREATE OR REPLACE AND RESOLVE JAVA SOURCE NAMED "a" AS
import java.lang.*;
public class A { /* it's a / b; */ }
/
SELECT 1 FROM dual;
CREATE JAVA SOURCE NAMED "b" AS
public class B { int x = 1; };
/
