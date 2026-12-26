.mode csv
.import ../data/a.tsv t
  .headers on
SELECT a.mode
FROM a;
.separator "\t"
