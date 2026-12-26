CREATE USER a IDENTIFIED VIA unix_socket OR mysql_native_password USING PASSWORD('x');
ALTER USER a IDENTIFIED VIA mysql_native_password USING 'invalid' OR unix_socket;
