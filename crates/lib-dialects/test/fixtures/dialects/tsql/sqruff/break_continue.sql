WHILE 1 = 1
BEGIN
    IF @a > 10 BREAK;
    SET @a = @a + 1;
    IF @a % 2 = 0 CONTINUE
    PRINT @a;
END;
