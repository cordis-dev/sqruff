CREATE DEFINER = 'a'@'localhost' PROCEDURE p (
    IN query longtext CHARACTER SET utf8mb4,
    OUT name varchar(5) CHARSET utf8mb4 COLLATE utf8mb4_bin
)
COMMENT 'Runs a query'
SQL SECURITY INVOKER
BEGIN
    DECLARE status varchar(3) CHARSET utf8mb4 DEFAULT 'NO';
    SELECT status;
END;
