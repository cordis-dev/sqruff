SELECT a >>= '10.0.0.1'::inet, a << b, a >> b FROM t WHERE a <<= '10.0.0.0/8'::cidr;
