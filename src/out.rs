use crate::block::{ItemContent, ItemPtr};
use crate::branch::{Branch, BranchPtr};
use crate::types::{AsPrelim, ToJson};
use crate::{
    any, Any, ArrayRef, Doc, GetString, In, MapPrelim, MapRef, ReadTxn, TextRef, XmlElementRef,
    XmlFragmentRef, XmlTextRef,
};
use std::convert::TryFrom;
use std::fmt::Formatter;
use std::sync::Arc;

/// Value that can be returned by Yrs data types. This includes [Any] which is an extension
/// representation of JSON, but also nested complex collaborative structures specific to Yrs.
#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    /// Any value that it treated as a single element in its entirety.
    Any(Any),
    /// Instance of a [TextRef].
    YText(TextRef),
    /// Instance of an [ArrayRef].
    YArray(ArrayRef),
    /// Instance of a [MapRef].
    YMap(MapRef),
    /// Instance of a [XmlElementRef].
    YXmlElement(XmlElementRef),
    /// Instance of a [XmlFragmentRef].
    YXmlFragment(XmlFragmentRef),
    /// Instance of a [XmlTextRef].
    YXmlText(XmlTextRef),
    /// Subdocument.
    YDoc(Doc),
    /// Instance of a [WeakRef] or unspecified type (requires manual casting).
    #[cfg(feature = "weak")]
    YWeakLink(crate::WeakRef<BranchPtr>),
    /// Instance of a shared collection of undefined type. Usually happens when it refers to a root
    /// type that has not been defined locally. Can also refer to a [WeakRef] if "weak" feature flag
    /// was not set.
    UndefinedRef(BranchPtr),
}

impl Default for Out {
    fn default() -> Self {
        Out::Any(Any::Undefined)
    }
}

impl Out {
    /// Attempts to convert current [Out] value directly onto a different type, as along as it
    /// implements [TryFrom] trait. If conversion is not possible, the original value is returned.
    #[inline]
    pub fn cast<T>(self) -> Result<T, Self>
    where
        T: TryFrom<Self, Error = Self>,
    {
        T::try_from(self)
    }

    /// Converts current value into stringified representation.
    pub fn to_string<T: ReadTxn>(self, txn: &T) -> String {
        match self {
            Out::Any(a) => a.to_string(),
            Out::YText(v) => v.get_string(txn),
            Out::YArray(v) => v.to_json(txn).to_string(),
            Out::YMap(v) => v.to_json(txn).to_string(),
            Out::YXmlElement(v) => v.get_string(txn),
            Out::YXmlFragment(v) => v.get_string(txn),
            Out::YXmlText(v) => v.get_string(txn),
            Out::YDoc(v) => v.to_string(),
            #[cfg(feature = "weak")]
            Out::YWeakLink(v) => {
                let text_ref: crate::WeakRef<TextRef> = crate::WeakRef::from(v);
                text_ref.get_string(txn)
            }
            Out::UndefinedRef(_) => "".to_string(),
        }
    }

    pub fn try_branch(&self) -> Option<&Branch> {
        match self {
            Out::YText(b) => Some(b.as_ref()),
            Out::YArray(b) => Some(b.as_ref()),
            Out::YMap(b) => Some(b.as_ref()),
            Out::YXmlElement(b) => Some(b.as_ref()),
            Out::YXmlFragment(b) => Some(b.as_ref()),
            Out::YXmlText(b) => Some(b.as_ref()),
            #[cfg(feature = "weak")]
            Out::YWeakLink(b) => Some(b.as_ref()),
            Out::UndefinedRef(b) => Some(b.as_ref()),
            Out::YDoc(_) => None,
            Out::Any(_) => None,
        }
    }
}

impl TryFrom<ItemPtr> for Out {
    type Error = ItemPtr;

    fn try_from(value: ItemPtr) -> Result<Self, Self::Error> {
        match value.content.get_last() {
            None => Err(value),
            Some(v) => Ok(v),
        }
    }
}

impl AsPrelim for Out {
    type Prelim = In;

    fn as_prelim<T: ReadTxn>(&self, txn: &T) -> Self::Prelim {
        out_as_prelim(self, txn)
    }
}

fn infer_out_from_undefined(branch: BranchPtr) -> Option<Out> {
    let has_map = !branch.map.is_empty();
    let mut ptr = branch.start;
    let has_list = ptr.is_some();
    let mut possible_text = false;
    while let Some(curr) = ptr {
        if !curr.is_deleted() {
            possible_text = matches!(
                &curr.content,
                ItemContent::Embed(_) | ItemContent::Format(_, _) | ItemContent::String(_)
            );
            break;
        }
        ptr = curr.right;
    }

    match (has_map, has_list, possible_text) {
        (true, false, false) => Some(Out::YMap(MapRef::from(branch))),
        (false, true, false) => Some(Out::YArray(ArrayRef::from(branch))),
        (false, _, true) => Some(Out::YText(TextRef::from(branch))),
        (true, _, true) => Some(Out::YXmlText(XmlTextRef::from(branch))),
        (true, true, false) => Some(Out::YXmlElement(XmlElementRef::from(branch))),
        _ => None, // if we have no content, default to empty map
    }
}

pub(crate) fn out_as_prelim<T: ReadTxn>(root: &Out, txn: &T) -> In {
    use crate::types::text::{DeltaPrelim, YChange};
    use crate::types::xml::{XmlDeltaPrelim, XmlIn};
    use crate::types::{Attrs, Delta};
    use crate::{Array, ArrayPrelim, Text, XmlElementPrelim, XmlFragment, XmlFragmentPrelim, XmlOut};
    use std::collections::HashMap;
    use std::iter::FromIterator;

    enum Frame {
        Array {
            pending: Vec<Out>,
            built: Vec<In>,
        },
        Map {
            pending: Vec<(Arc<str>, Out)>,
            built: HashMap<Arc<str>, In>,
            current_key: Option<Arc<str>>,
        },
        Text {
            pending: Vec<(Out, Option<Box<Attrs>>)>,
            built: Vec<Delta<In>>,
            current_attrs: Option<Box<Attrs>>,
        },
        XmlText {
            attributes: HashMap<Arc<str>, String>,
            pending: Vec<(Out, Option<Box<Attrs>>)>,
            built: Vec<Delta<In>>,
            current_attrs: Option<Box<Attrs>>,
        },
        XmlElement {
            tag: Arc<str>,
            attributes: HashMap<Arc<str>, String>,
            pending: Vec<Out>,
            built: Vec<XmlIn>,
        },
        XmlFragment {
            pending: Vec<Out>,
            built: Vec<XmlIn>,
        },
    }

    fn xml_attrs<T: ReadTxn>(branch: &Branch, txn: &T) -> HashMap<Arc<str>, String> {
        branch
            .map
            .iter()
            .flat_map(|(k, ptr)| {
                if ptr.is_deleted() {
                    None
                } else if let Some(value) = ptr.content.get_last() {
                    Some((k.clone(), value.to_string(txn)))
                } else {
                    None
                }
            })
            .collect()
    }

    let mut stack: Vec<Frame> = Vec::new();
    let mut current: Option<Out> = Some(root.clone());

    loop {
        let mut completed: Option<In> = None;

        if let Some(out) = current.take() {
            let resolved = match out {
                Out::UndefinedRef(branch) => match infer_out_from_undefined(branch) {
                    Some(inferred) => inferred,
                    None => {
                        completed = Some(In::Map(MapPrelim::default()));
                        Out::Any(Any::Undefined)
                    }
                },
                other => other,
            };

            if completed.is_none() {
                let at_depth_limit = stack.len() >= Any::DEFAULT_MAX_DEPTH;
                match resolved {
                    Out::Any(any) => completed = Some(In::Any(any)),
                    Out::YDoc(doc) => completed = Some(In::Doc(doc)),
                    #[cfg(feature = "weak")]
                    Out::YWeakLink(v) => completed = Some(In::WeakLink(v.as_prelim(txn))),
                    Out::YArray(_) if at_depth_limit => {
                        completed = Some(In::Array(ArrayPrelim::default()));
                    }
                    Out::YMap(_) if at_depth_limit => {
                        completed = Some(In::Map(MapPrelim::default()));
                    }
                    Out::YText(_) if at_depth_limit => {
                        completed = Some(In::Text(DeltaPrelim(Vec::new())));
                    }
                    Out::YXmlText(xml_text) if at_depth_limit => {
                        let attributes = xml_attrs(xml_text.as_ref(), txn);
                        completed = Some(In::XmlText(XmlDeltaPrelim {
                            attributes,
                            delta: Vec::new(),
                        }));
                    }
                    Out::YXmlElement(elem) if at_depth_limit => {
                        let attributes = xml_attrs(elem.as_ref(), txn);
                        completed = Some(In::XmlElement(XmlElementPrelim {
                            tag: elem.tag().clone(),
                            attributes,
                            children: Vec::new(),
                        }));
                    }
                    Out::YXmlFragment(_) if at_depth_limit => {
                        completed = Some(In::XmlFragment(XmlFragmentPrelim::default()));
                    }
                    Out::YArray(arr) => {
                        let mut pending: Vec<Out> = arr.iter(txn).collect();
                        pending.reverse();
                        let cap = pending.len();
                        if cap == 0 {
                            completed = Some(In::Array(ArrayPrelim::default()));
                        } else {
                            stack.push(Frame::Array {
                                pending,
                                built: Vec::with_capacity(cap),
                            });
                        }
                    }
                    Out::YMap(map) => {
                        let mut pending = Vec::new();
                        for (key, &ptr) in map.as_ref().map.iter() {
                            if !ptr.is_deleted() {
                                if let Ok(value) = Out::try_from(ptr) {
                                    pending.push((key.clone(), value));
                                }
                            }
                        }
                        if pending.is_empty() {
                            completed = Some(In::Map(MapPrelim::default()));
                        } else {
                            let cap = pending.len();
                            stack.push(Frame::Map {
                                pending,
                                built: HashMap::with_capacity(cap),
                                current_key: None,
                            });
                        }
                    }
                    Out::YText(text) => {
                        let mut pending: Vec<_> = text
                            .diff(txn, YChange::identity)
                            .into_iter()
                            .map(|d| (d.insert, d.attributes))
                            .collect();
                        pending.reverse();
                        if pending.is_empty() {
                            completed = Some(In::Text(DeltaPrelim(Vec::new())));
                        } else {
                            let cap = pending.len();
                            stack.push(Frame::Text {
                                pending,
                                built: Vec::with_capacity(cap),
                                current_attrs: None,
                            });
                        }
                    }
                    Out::YXmlText(xml_text) => {
                        let attributes = xml_attrs(xml_text.as_ref(), txn);
                        let mut pending: Vec<_> = xml_text
                            .diff(txn, YChange::identity)
                            .into_iter()
                            .map(|d| (d.insert, d.attributes))
                            .collect();
                        pending.reverse();
                        if pending.is_empty() {
                            completed = Some(In::XmlText(XmlDeltaPrelim {
                                attributes,
                                delta: Vec::new(),
                            }));
                        } else {
                            let cap = pending.len();
                            stack.push(Frame::XmlText {
                                attributes,
                                pending,
                                built: Vec::with_capacity(cap),
                                current_attrs: None,
                            });
                        }
                    }
                    Out::YXmlElement(elem) => {
                        let attributes = xml_attrs(elem.as_ref(), txn);
                        let tag = elem.tag().clone();
                        let mut pending: Vec<Out> = elem
                            .children(txn)
                            .map(|v| match v {
                                XmlOut::Element(v) => Out::YXmlElement(v),
                                XmlOut::Fragment(v) => Out::YXmlFragment(v),
                                XmlOut::Text(v) => Out::YXmlText(v),
                            })
                            .collect();
                        pending.reverse();
                        if pending.is_empty() {
                            completed = Some(In::XmlElement(XmlElementPrelim {
                                tag,
                                attributes,
                                children: Vec::new(),
                            }));
                        } else {
                            let cap = pending.len();
                            stack.push(Frame::XmlElement {
                                tag,
                                attributes,
                                pending,
                                built: Vec::with_capacity(cap),
                            });
                        }
                    }
                    Out::YXmlFragment(frag) => {
                        let mut pending: Vec<Out> = frag
                            .children(txn)
                            .map(|v| match v {
                                XmlOut::Element(v) => Out::YXmlElement(v),
                                XmlOut::Fragment(v) => Out::YXmlFragment(v),
                                XmlOut::Text(v) => Out::YXmlText(v),
                            })
                            .collect();
                        pending.reverse();
                        if pending.is_empty() {
                            completed = Some(In::XmlFragment(XmlFragmentPrelim::default()));
                        } else {
                            let cap = pending.len();
                            stack.push(Frame::XmlFragment {
                                pending,
                                built: Vec::with_capacity(cap),
                            });
                        }
                    }
                    Out::UndefinedRef(_) => unreachable!(),
                }
            }
        }

        while let Some(val) = completed.take() {
            match stack.last_mut() {
                None => return val,
                Some(Frame::Array { built, .. }) => built.push(val),
                Some(Frame::Map {
                    built, current_key, ..
                }) => {
                    if let Some(key) = current_key.take() {
                        built.insert(key, val);
                    }
                }
                Some(Frame::Text {
                    built,
                    current_attrs,
                    ..
                })
                | Some(Frame::XmlText {
                    built,
                    current_attrs,
                    ..
                }) => {
                    built.push(Delta::Inserted(val, current_attrs.take()));
                }
                Some(Frame::XmlElement { built, .. })
                | Some(Frame::XmlFragment { built, .. }) => {
                    let xml_in = match val {
                        In::XmlElement(v) => XmlIn::Element(v),
                        In::XmlFragment(v) => XmlIn::Fragment(v),
                        In::XmlText(v) => XmlIn::Text(v),
                        _ => unreachable!(),
                    };
                    built.push(xml_in);
                }
            }

            let finished = match stack.last() {
                Some(Frame::Array { pending, .. })
                | Some(Frame::XmlElement { pending, .. })
                | Some(Frame::XmlFragment { pending, .. }) => pending.is_empty(),
                Some(Frame::Map { pending, .. }) => pending.is_empty(),
                Some(Frame::Text { pending, .. }) | Some(Frame::XmlText { pending, .. }) => {
                    pending.is_empty()
                }
                None => false,
            };

            if finished {
                completed = Some(match stack.pop().unwrap() {
                    Frame::Array { built, .. } => In::Array(ArrayPrelim::from_iter(built)),
                    Frame::Map { built, .. } => In::Map(MapPrelim::from_iter(built)),
                    Frame::Text { built, .. } => In::Text(DeltaPrelim(built)),
                    Frame::XmlText {
                        attributes, built, ..
                    } => In::XmlText(XmlDeltaPrelim {
                        attributes,
                        delta: built,
                    }),
                    Frame::XmlElement {
                        tag,
                        attributes,
                        built,
                        ..
                    } => In::XmlElement(XmlElementPrelim {
                        tag,
                        attributes,
                        children: built,
                    }),
                    Frame::XmlFragment { built, .. } => In::XmlFragment(XmlFragmentPrelim(built)),
                });
            }
        }

        match stack.last_mut() {
            Some(Frame::Array { pending, .. })
            | Some(Frame::XmlElement { pending, .. })
            | Some(Frame::XmlFragment { pending, .. }) => {
                current = pending.pop();
            }
            Some(Frame::Map {
                pending,
                current_key,
                ..
            }) => {
                if let Some((k, v)) = pending.pop() {
                    *current_key = Some(k);
                    current = Some(v);
                }
            }
            Some(Frame::Text {
                pending,
                current_attrs,
                ..
            })
            | Some(Frame::XmlText {
                pending,
                current_attrs,
                ..
            }) => {
                if let Some((v, attrs)) = pending.pop() {
                    *current_attrs = attrs;
                    current = Some(v);
                }
            }
            None => unreachable!(),
        }
    }
}

pub(crate) fn out_to_json<T: ReadTxn>(root: &Out, txn: &T) -> Any {
    use crate::block_iter::BlockIter;
    use std::collections::HashMap;

    enum Frame {
        Array {
            pending: Vec<Out>,
            built: Vec<Any>,
        },
        Map {
            pending: Vec<(String, Out)>,
            built: HashMap<String, Any>,
            current_key: Option<String>,
        },
    }

    let mut stack: Vec<Frame> = Vec::new();
    let mut current: Option<Out> = Some(root.clone());

    loop {
        let mut completed: Option<Any> = None;

        if let Some(out) = current.take() {
            let at_depth_limit = stack.len() >= Any::DEFAULT_MAX_DEPTH;
            match out {
                Out::Any(v) => completed = Some(v),
                Out::YText(v) => completed = Some(Any::from(v.get_string(txn))),
                Out::YXmlElement(v) => completed = Some(Any::from(v.get_string(txn))),
                Out::YXmlFragment(v) => completed = Some(Any::from(v.get_string(txn))),
                Out::YXmlText(v) => completed = Some(Any::from(v.get_string(txn))),
                Out::YDoc(v) => completed = Some(any!({ "guid": v.guid().as_ref() })),
                #[cfg(feature = "weak")]
                Out::YWeakLink(_) => completed = Some(Any::Undefined),
                Out::UndefinedRef(_) => completed = Some(Any::Undefined),
                Out::YArray(_) | Out::YMap(_) if at_depth_limit => {
                    completed = Some(Any::Undefined);
                }
                Out::YArray(v) => {
                    let branch = BranchPtr::from(v.as_ref());
                    let mut walker = BlockIter::new(branch);
                    let len = branch.len();
                    let mut buf = vec![Out::default(); len as usize];
                    let read = walker.slice(txn, &mut buf);
                    if read != len {
                        panic!(
                            "Defect: Array::to_json didn't read all elements ({}/{})",
                            read, len
                        );
                    }
                    if buf.is_empty() {
                        completed = Some(Any::Array(Arc::from(Vec::new())));
                    } else {
                        let cap = buf.len();
                        buf.reverse();
                        stack.push(Frame::Array {
                            pending: buf,
                            built: Vec::with_capacity(cap),
                        });
                    }
                }
                Out::YMap(v) => {
                    let branch = v.as_ref();
                    let mut pending = Vec::new();
                    for (key, item) in branch.map.iter() {
                        if !item.is_deleted() {
                            let last = item.content.get_last().unwrap_or(Out::Any(Any::Null));
                            pending.push((key.to_string(), last));
                        }
                    }
                    if pending.is_empty() {
                        completed = Some(Any::Map(Arc::new(HashMap::new())));
                    } else {
                        let cap = pending.len();
                        stack.push(Frame::Map {
                            pending,
                            built: HashMap::with_capacity(cap),
                            current_key: None,
                        });
                    }
                }
            }
        }

        while let Some(val) = completed.take() {
            match stack.last_mut() {
                None => return val,
                Some(Frame::Array { built, .. }) => built.push(val),
                Some(Frame::Map {
                    built, current_key, ..
                }) => {
                    if let Some(key) = current_key.take() {
                        built.insert(key, val);
                    }
                }
            }

            let finished = match stack.last() {
                Some(Frame::Array { pending, .. }) => pending.is_empty(),
                Some(Frame::Map { pending, .. }) => pending.is_empty(),
                None => false,
            };

            if finished {
                completed = Some(match stack.pop().unwrap() {
                    Frame::Array { built, .. } => Any::Array(Arc::from(built)),
                    Frame::Map { built, .. } => Any::Map(Arc::new(built)),
                });
            }
        }

        match stack.last_mut() {
            Some(Frame::Array { pending, .. }) => {
                current = pending.pop();
            }
            Some(Frame::Map {
                pending,
                current_key,
                ..
            }) => {
                if let Some((k, v)) = pending.pop() {
                    *current_key = Some(k);
                    current = Some(v);
                }
            }
            None => unreachable!(),
        }
    }
}

impl<T> From<T> for Out
where
    T: Into<Any>,
{
    fn from(v: T) -> Self {
        let any: Any = v.into();
        Out::Any(any)
    }
}

//FIXME: what we would like to have is an automatic trait implementation of TryFrom<Value> for
// any type that implements TryFrom<Any,Error=Any>, but this causes compiler error.
macro_rules! impl_try_from {
    ($t:ty) => {
        impl TryFrom<Out> for $t {
            type Error = Out;

            fn try_from(value: Out) -> Result<Self, Self::Error> {
                use std::convert::TryInto;
                match value {
                    Out::Any(any) => any.try_into().map_err(Out::Any),
                    other => Err(other),
                }
            }
        }
    };
}

impl_try_from!(bool);
impl_try_from!(f32);
impl_try_from!(f64);
impl_try_from!(i16);
impl_try_from!(i32);
impl_try_from!(u16);
impl_try_from!(u32);
impl_try_from!(i64);
impl_try_from!(isize);
impl_try_from!(String);
impl_try_from!(Arc<str>);
impl_try_from!(Vec<u8>);
impl_try_from!(Arc<[u8]>);

impl ToJson for Out {
    /// Converts current value into [Any] object equivalent that resembles enhanced JSON payload.
    /// Rules are:
    ///
    /// - Primitive types ([Out::Any]) are passed right away, as no transformation is needed.
    /// - [Out::YArray] is converted into JSON-like array.
    /// - [Out::YMap] is converted into JSON-like object map.
    /// - [Out::YText], [Out::YXmlText] and [Out::YXmlElement] are converted into strings
    ///   (XML types are stringified XML representation).
    fn to_json<T: ReadTxn>(&self, txn: &T) -> Any {
        out_to_json(self, txn)
    }
}

impl std::fmt::Display for Out {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            Out::Any(v) => std::fmt::Display::fmt(v, f),
            Out::YText(_) => write!(f, "TextRef"),
            Out::YArray(_) => write!(f, "ArrayRef"),
            Out::YMap(_) => write!(f, "MapRef"),
            Out::YXmlElement(_) => write!(f, "XmlElementRef"),
            Out::YXmlFragment(_) => write!(f, "XmlFragmentRef"),
            Out::YXmlText(_) => write!(f, "XmlTextRef"),
            #[cfg(feature = "weak")]
            Out::YWeakLink(_) => write!(f, "WeakRef"),
            Out::YDoc(v) => write!(f, "Doc(guid:{})", v.guid()),
            Out::UndefinedRef(_) => write!(f, "UndefinedRef"),
        }
    }
}
