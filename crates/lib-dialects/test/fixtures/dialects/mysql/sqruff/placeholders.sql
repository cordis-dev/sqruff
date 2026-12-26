SELECT * FROM users WHERE id = ? AND name LIKE CONCAT('%', ?, '%') ORDER BY name LIMIT ?, ?;
SELECT * FROM users WHERE id = :id AND role IN (:role) LIMIT ? OFFSET ?;
INSERT INTO users (id, name) VALUES (?, ?), (:id, :name);
