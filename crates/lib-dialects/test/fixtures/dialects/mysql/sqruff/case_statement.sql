DELIMITER //
CREATE PROCEDURE month_name(IN month INT)
BEGIN
  DECLARE result CHAR(50);
  CASE
    WHEN month = 1 THEN SET result = 'January';
    WHEN month = 2 THEN SET result = 'February'; SELECT 1;
    ELSE SET result = 'other';
  END CASE;
  CASE month WHEN 1 THEN SELECT CASE WHEN 1 THEN 2 END; END CASE;
END //
DELIMITER ;
