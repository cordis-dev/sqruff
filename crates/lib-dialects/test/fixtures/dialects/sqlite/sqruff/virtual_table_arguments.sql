CREATE VIRTUAL TABLE a USING vss0(embedding(1536));
CREATE VIRTUAL TABLE b USING vec0(id integer primary key, embedding float[384] distance_metric=cosine);
CREATE VIRTUAL TABLE c USING fts5(title, body, content='posts');
