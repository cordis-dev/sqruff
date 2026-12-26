CREATE SYNONYM dbo.s FOR [server].[db].[dbo].[t];
IF EXISTS (SELECT 1 FROM sys.synonyms) BEGIN DROP SYNONYM dbo.s END
GO
DROP SYNONYM IF EXISTS dbo.s;
