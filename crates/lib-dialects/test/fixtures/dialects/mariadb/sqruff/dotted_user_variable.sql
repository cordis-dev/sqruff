SET @sys.debug = NULL;
SELECT IF(@sys.debug IS NULL, 1, 2);
