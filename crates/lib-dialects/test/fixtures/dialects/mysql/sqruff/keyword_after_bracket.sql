SELECT LOWER(REPLACE(@@hostname, '_', '-'))INTO @current_hostname;
SELECT count(*)FROM t;
