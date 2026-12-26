SELECT a.id FROM person AS a, follows AS f, person AS b WHERE MATCH(a-(f)->b) AND a.id = 1;
