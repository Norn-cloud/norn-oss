use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamingPatternToken<'a> {
    Literal(&'a str),
    YearFour,
    YearTwo,
    Month,
    Day,
    ScopeField(&'a str),
    Counter { width: u8 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NamingPatternError {
    Empty,
    UnmatchedClosingBrace,
    UnclosedToken,
    UnknownToken,
    InvalidCounterWidth,
    MissingCounter,
    MultipleCounters,
    AdjacentVariables,
}

impl fmt::Display for NamingPatternError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Empty => "pattern must not be empty",
            Self::UnmatchedClosingBrace => "closing brace has no matching opening brace",
            Self::UnclosedToken => "opening brace has no matching closing brace",
            Self::UnknownToken => "token must be a supported date, counter, or scope field",
            Self::InvalidCounterWidth => "counter width must be one to eighteen # characters",
            Self::MissingCounter => "pattern must contain exactly one counter token",
            Self::MultipleCounters => "pattern contains more than one counter token",
            Self::AdjacentVariables => {
                "a boundary involving a scope token requires a delimiter outside its value alphabet"
            }
        })
    }
}

impl std::error::Error for NamingPatternError {}

pub fn parse_naming_series_pattern(
    pattern: &str,
) -> Result<Vec<NamingPatternToken<'_>>, NamingPatternError> {
    if pattern.trim().is_empty() {
        return Err(NamingPatternError::Empty);
    }

    let mut remaining = pattern;
    let mut tokens = Vec::new();
    let mut counter_count = 0_u8;
    let mut previous_token = false;
    let mut previous_scope = false;
    let mut has_safe_delimiter = false;

    while !remaining.is_empty() {
        let open = remaining.find('{');
        let close = remaining.find('}');
        if close.is_some_and(|close| open.is_none_or(|open| close < open)) {
            return Err(NamingPatternError::UnmatchedClosingBrace);
        }

        let Some(open) = open else {
            tokens.push(NamingPatternToken::Literal(remaining));
            break;
        };
        let literal = remaining
            .get(..open)
            .ok_or(NamingPatternError::UnknownToken)?;
        if !literal.is_empty() {
            tokens.push(NamingPatternToken::Literal(literal));
            has_safe_delimiter |= literal
                .chars()
                .any(|character| !(character.is_ascii_alphanumeric() || character == '_'));
        }

        let token_start = open
            .checked_add(1)
            .ok_or(NamingPatternError::UnknownToken)?;
        let tail = remaining
            .get(token_start..)
            .ok_or(NamingPatternError::UnknownToken)?;
        let token_end = tail.find('}').ok_or(NamingPatternError::UnclosedToken)?;
        let token_text = tail
            .get(..token_end)
            .ok_or(NamingPatternError::UnknownToken)?;
        let next = token_start
            .checked_add(token_end)
            .and_then(|index| index.checked_add(1))
            .ok_or(NamingPatternError::UnknownToken)?;
        remaining = remaining
            .get(next..)
            .ok_or(NamingPatternError::UnknownToken)?;

        let token = match token_text {
            "YYYY" => NamingPatternToken::YearFour,
            "YY" => NamingPatternToken::YearTwo,
            "MM" => NamingPatternToken::Month,
            "DD" => NamingPatternToken::Day,
            value if !value.is_empty() && value.bytes().all(|byte| byte == b'#') => {
                let width = u8::try_from(value.len())
                    .map_err(|_error| NamingPatternError::InvalidCounterWidth)?;
                if !(1..=18).contains(&width) {
                    return Err(NamingPatternError::InvalidCounterWidth);
                }
                counter_count = counter_count.saturating_add(1);
                NamingPatternToken::Counter { width }
            }
            value if is_member_id(value) => NamingPatternToken::ScopeField(value),
            _ => return Err(NamingPatternError::UnknownToken),
        };

        let current_scope = matches!(token, NamingPatternToken::ScopeField(_));
        if previous_token && (previous_scope || current_scope) && !has_safe_delimiter {
            return Err(NamingPatternError::AdjacentVariables);
        }
        previous_token = true;
        previous_scope = current_scope;
        has_safe_delimiter = false;
        tokens.push(token);
    }

    match counter_count {
        0 => Err(NamingPatternError::MissingCounter),
        1 => Ok(tokens),
        _ => Err(NamingPatternError::MultipleCounters),
    }
}

fn is_member_id(value: &str) -> bool {
    let mut bytes = value.bytes();
    bytes.next().is_some_and(|first| first.is_ascii_lowercase())
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}
