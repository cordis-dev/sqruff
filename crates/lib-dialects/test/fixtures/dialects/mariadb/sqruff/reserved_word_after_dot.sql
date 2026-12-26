SELECT p.key, p.primary, `p`.group FROM app.table AS p WHERE p.key IS NULL;
CREATE TABLE IF NOT EXISTS app.grant (id BIGINT);
