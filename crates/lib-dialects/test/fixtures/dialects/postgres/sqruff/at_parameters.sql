SELECT id FROM users WHERE id = @id AND role = ANY(@roles::text[]);
UPDATE users SET name = coalesce(@name, name) WHERE id = @id;
SELECT a.geom@b.geom, a.x @b.y, a.tags @> b.tags FROM a, b;
SELECT @t.a, @(t.a - t.b) FROM t WHERE @t.a > @limit;
