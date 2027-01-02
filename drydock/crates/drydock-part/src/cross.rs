use crate::Reader;

/// An argument or answer of a call, which may hold streams: how it crosses with each [`Reader`] in
/// it replaced by what stands for a stream there.
pub trait Cross: Sized + Send + 'static {
    type As<B: Send + 'static>: Send + 'static;
    fn out<B: Send + 'static, E>(self, stream: &mut impl FnMut(Reader) -> Result<B, E>) -> Result<Self::As<B>, E>;
    fn back<B: Send + 'static, E>(crossed: Self::As<B>, stream: &mut impl FnMut(B) -> Result<Reader, E>) -> Result<Self, E>;
}
impl Cross for Reader {
    type As<B: Send + 'static> = B;
    fn out<B: Send + 'static, E>(self, stream: &mut impl FnMut(Reader) -> Result<B, E>) -> Result<B, E> {
        stream(self)
    }
    fn back<B: Send + 'static, E>(crossed: B, stream: &mut impl FnMut(B) -> Result<Reader, E>) -> Result<Self, E> {
        stream(crossed)
    }
}
macro_rules! no_stream {
    ($($type:ty),*) => {$(
        impl Cross for $type {
            type As<B: Send + 'static> = Self;
            fn out<B: Send + 'static, E>(self, _: &mut impl FnMut(Reader) -> Result<B, E>) -> Result<Self, E> {
                Ok(self)
            }
            fn back<B: Send + 'static, E>(crossed: Self, _: &mut impl FnMut(B) -> Result<Reader, E>) -> Result<Self, E> {
                Ok(crossed)
            }
        }
    )*};
}
no_stream!((), bool, u16, u64, String, Option<u16>, Option<u64>, Option<String>, Option<crate::Crossing>, Vec<u8>, Vec<(String, Vec<u8>)>);
impl<T: Cross, F: Cross> Cross for Result<T, F> {
    type As<B: Send + 'static> = Result<T::As<B>, F::As<B>>;
    fn out<B: Send + 'static, E>(self, stream: &mut impl FnMut(Reader) -> Result<B, E>) -> Result<Self::As<B>, E> {
        Ok(match self {
            Ok(value) => Ok(value.out(stream)?),
            Err(error) => Err(error.out(stream)?),
        })
    }
    fn back<B: Send + 'static, E>(crossed: Self::As<B>, stream: &mut impl FnMut(B) -> Result<Reader, E>) -> Result<Self, E> {
        Ok(match crossed {
            Ok(value) => Ok(T::back(value, stream)?),
            Err(error) => Err(F::back(error, stream)?),
        })
    }
}
macro_rules! tuple {
    ($($name:ident),*) => {
        #[expect(non_snake_case, reason = "each value has its type's name")]
        impl<$($name: Cross),*> Cross for ($($name,)*) {
            type As<Stream: Send + 'static> = ($($name::As<Stream>,)*);
            fn out<Stream: Send + 'static, Error>(
                self,
                stream: &mut impl FnMut(Reader) -> Result<Stream, Error>,
            ) -> Result<Self::As<Stream>, Error> {
                let ($($name,)*) = self;
                Ok(($($name.out(stream)?,)*))
            }
            fn back<Stream: Send + 'static, Error>(
                crossed: Self::As<Stream>,
                stream: &mut impl FnMut(Stream) -> Result<Reader, Error>,
            ) -> Result<Self, Error> {
                let ($($name,)*) = crossed;
                Ok(($($name::back($name, stream)?,)*))
            }
        }
    };
}
tuple!(A);
tuple!(A, B);
tuple!(A, B, C);
tuple!(A, B, C, D);
tuple!(A, B, C, D, F);
