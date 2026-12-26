LOAD DATA LOCAL INFILE 'a.csv' INTO TABLE t FIELDS TERMINATED BY ',' (@a, @b) SET a = @a, b = NULLIF(@b, '');
