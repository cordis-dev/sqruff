SELECT t.a FROM ROWS FROM (f(1), g(2)) AS t (a, b);
SELECT rows FROM ROWS FROM (json_to_recordset('[]') AS (a int, b text)) WITH ORDINALITY;
