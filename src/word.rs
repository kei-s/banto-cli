//! Closed sets of words that the ledger stores and the JSON prints. A [`word_enum!`] type reads its stored word once,
//! where a ledger row enters (`FromSql`), and writes the same word back (`ToSql`, `Serialize`, `Display`), so the code in
//! between matches on variants instead of comparing strings.

/// Defines an enum whose variants stand for fixed words: `as_str`, `parse`, `Display`, `Serialize`, `ToSql` and
/// `FromSql` (an unknown stored word is an error of the row read).
macro_rules! word_enum {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $($(#[$vmeta:meta])* $var:ident => $word:literal),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        $vis enum $name {
            $($(#[$vmeta])* $var),+
        }

        impl $name {
            /// The stored word.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $($name::$var => $word),+
                }
            }

            /// The variant of a stored word (None for any other word).
            pub fn parse(word: &str) -> Option<$name> {
                match word {
                    $($word => Some($name::$var),)+
                    _ => None,
                }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.serialize_str(self.as_str())
            }
        }

        impl rusqlite::types::ToSql for $name {
            fn to_sql(&self) -> rusqlite::Result<rusqlite::types::ToSqlOutput<'_>> {
                Ok(self.as_str().into())
            }
        }

        impl rusqlite::types::FromSql for $name {
            fn column_result(v: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
                let s = v.as_str()?;
                $name::parse(s).ok_or_else(|| {
                    rusqlite::types::FromSqlError::Other(
                        format!("not a {} word: {s}", stringify!($name)).into(),
                    )
                })
            }
        }
    };
}
pub(crate) use word_enum;
