CREATE TABLE t (
    a INT,
    UNIQUE (a)
    CONSTRAINT f FOREIGN KEY (a) REFERENCES u (id),
    CHECK (a > 0)
);
