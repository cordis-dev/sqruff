CREATE OR REPLACE PROCEDURAL LANGUAGE plpgsql;
CREATE TRUSTED LANGUAGE plsample HANDLER call_handler INLINE inline_handler VALIDATOR plsample_validator;
