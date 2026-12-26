GRANT anon, authenticated TO authenticator;
REVOKE anon, authenticated FROM authenticator;
GRANT ALL ON language TO reader;
GRANT ALL ON LANGUAGE plpgsql TO reader;
