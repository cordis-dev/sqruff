CREATE TABLE groups (rank INT, lead VARCHAR(255), system INT);
UPDATE groups SET rank = 3 WHERE system != 4;
SELECT rank, RANK() OVER (ORDER BY lead), LEAD(rank, 1) OVER w FROM groups WINDOW w AS (ORDER BY rank);
