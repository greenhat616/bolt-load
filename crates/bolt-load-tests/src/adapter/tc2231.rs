//! Independent byte examples keyed by Julian Reschke's tc2231 scenarios
//! <http://test.greenbytes.de/tech/tc2231/>. The first 87 IDs follow the
//! http-content-disposition 0.2.2 index. The last two cover mislabeled bytes.
//!
//! Our expectations describe HTTP response fields. Invalid token syntax,
//! quoted extensions, bad escapes and duplicates fail strict parsing. Only
//! empty slots here recover a name. We neither guess encodings for opaque
//! octets nor interpret encoded words, plain percent escapes or continuations.
//! Names include path separators at this layer. The task tests exercise the
//! three absolute paths, and the adapter tests cover the 403 status separately.

use self::Expected::{Absent, BadUtf8, Invalid, Name, Opaque, Path, Recover, Segments};

/// How this field is interpreted by strict and download readers.
#[derive(Clone, Copy, Debug)]
pub enum Expected {
    /// Invalid HTTP syntax with no recoverable name.
    Invalid,
    /// Strict syntax error but downloaders skip an empty slot.
    Recover(&'static str),
    /// Plain bytes without a declared charset.
    Opaque,
    /// The declared UTF-8 cannot represent the supplied bytes.
    BadUtf8,
    /// No filename parameter.
    Absent,
    /// RFC 2231 continuation parameters remain separate in HTTP.
    Segments,
    /// The same name at all layers.
    Name(&'static str),
    /// The suggested name and the final component used by save_into.
    Path(&'static str, &'static str),
}

impl Expected {
    /// Untrusted name, before applying filesystem policy.
    #[must_use]
    pub fn suggested(self) -> Option<&'static str> {
        match self {
            Recover(name) | Name(name) | Path(name, _) => Some(name),
            _ => None,
        }
    }

    /// Expected resolution under the task's destination policy.
    #[must_use]
    pub fn component(self) -> Option<&'static str> {
        match self {
            Path(_, component) => Some(component),
            _ => self.suggested(),
        }
    }
}

/// Stable scenario ID, raw field bytes and expected outcome.
#[rustfmt::skip]
pub const CASES: [(&str, &[u8], Expected); 89] = [
    ("inlonly", b" Inline ", Absent),
    ("inlonlyquoted", b"\"Inline\"", Invalid),
    ("inlwithasciifilename", b"InLine; filename=\"map.htm\"", Name("map.htm")),
    ("inlwithfnattach", b"inline; filename=\"attachment note!\"", Name("attachment note!")),
    ("inlwithasciifilenamepdf", b"inline;filename=\"d.pdf\"", Name("d.pdf")),
    ("attonly", b"attachment", Absent),
    ("attonlyquoted", b"\"Attachment\"", Invalid),
    ("attonly403", b"attachment", Absent),
    ("attonlyucase", b"AtTAchMENT", Absent),
    ("attwithasciifilename", b"attachment;filename=\"job.htm\"", Name("job.htm")),
    ("attwithasciifilename25", b"attachment;filename=\"abcdefghijklmnopqrstuvwxy\"", Name("abcdefghijklmnopqrstuvwxy")),
    ("attwithasciifilename35", b"attachment;filename=\"abcdefghijklmnopqrstuvwxyz123456789\"", Name("abcdefghijklmnopqrstuvwxyz123456789")),
    ("attwithasciifnescapedchar", b"attachment;filename=\"no\\te\"", Name("note")),
    ("attwithasciifnescapedquote", b"attachment;filename=\"say \\\"hi\\\"\"", Name("say \"hi\"")),
    ("attwithquotedsemicolon", b"attachment;filename=\"a;b\"", Name("a;b")),
    ("attwithfilenameandextparam", b"attachment;v=zero;filename=\"x\"", Name("x")),
    ("attwithfilenameandextparamescaped", b"attachment;v=\"\\\\\\\"\";filename=\"x\"", Name("x")),
    ("attwithasciifilenameucase", b"attachment;FILENAME=\"run\"", Name("run")),
    ("attwithasciifilenamenq", b"attachment;filename=run", Name("run")),
    ("attwithtokfncommanq", b"attachment;filename=n,m", Invalid),
    ("attwithasciifilenamenqs", b"attachment;filename=x ;", Recover("x")),
    ("attemptyparam", b"attachment; ;filename=y", Recover("y")),
    ("attwithasciifilenamenqws", b"attachment;filename=zip dir", Invalid),
    ("attwithfntokensq", b"attachment;filename='log'", Name("'log'")),
    ("attwithisofnplain", b"attachment;filename=\"r-\xf1\"", Opaque),
    ("attwithutf8fnplain", b"attachment;filename=\"r-\xc3\xb1\"", Opaque),
    ("attwithfnrawpctenca", b"attachment;filename=\"a%42\"", Name("a%42")),
    ("attwithfnusingpct", b"attachment;filename=\"75%\"", Name("75%")),
    ("attwithfnrawpctencaq", b"attachment;filename=\"a%\\42\"", Name("a%42")),
    ("attwithnamepct", b"attachment;name=\"%42\"", Absent),
    ("attwithfilenamepctandiso", b"attachment;filename=\"\xf1%42\"", Opaque),
    ("attwithfnrawpctenclong", b"attachment;filename=\"%C3%B1%20%F0%9F%93%8E\"", Name("%C3%B1%20%F0%9F%93%8E")),
    ("attwithasciifilenamews1", b"attachment; filename  = \"ws\"", Name("ws")),
    ("attwith2filenames", b"attachment;filename=p;FiLename=q", Invalid),
    ("attfnbrokentoken", b"attachment;filename=item[2](x)", Invalid),
    ("attfnbrokentokeniso", b"attachment;filename=\xf1", Invalid),
    ("attfnbrokentokenutf", b"attachment;filename=\xc3\xb1", Invalid),
    ("attmissingdisposition", b"filename=a", Invalid),
    ("attmissingdisposition2", b"id=s;filename=a", Invalid),
    ("attmissingdisposition3", b"\"id;filename=a;b\";filename=c", Invalid),
    ("attmissingdisposition4", b"filename=a,filename=b", Invalid),
    ("emptydisposition", b";filename=m", Invalid),
    ("doublecolon", b": attachment;filename=m", Invalid),
    ("attandinline", b"inline;attachment;filename=m", Invalid),
    ("attandinline2", b"attachment;inline;filename=m", Invalid),
    ("attbrokenquotedfn", b"attachment;filename=\"n\".exe", Invalid),
    ("attbrokenquotedfn2", b"attachment;filename=\"no end", Invalid),
    ("attbrokenquotedfn3", b"attachment;filename=a\"x;y\"z", Invalid),
    ("attmultinstances", b"attachment;filename=a,inline;filename=b", Invalid),
    ("attmissingdelim", b"attachment;p=q filename=j", Invalid),
    ("attmissingdelim2", b"attachment;filename=j p=q", Invalid),
    ("attmissingdelim3", b"attachment filename=j", Invalid),
    ("attreversed", b"filename=j;attachment", Invalid),
    ("attconfusedparam", b"attachment;notfilename=value", Absent),
    ("attabspath", b"attachment;filename=\"/root.csv\"", Path("/root.csv", "root.csv")),
    ("attabspathwin", b"attachment;filename=\"\\\\drive.csv\"", Path("\\drive.csv", "drive.csv")),
    ("attcdate", b"attachment;creation-date=\"Tue, 14 Jan 2020 00:00:00 GMT\"", Absent),
    ("attmdate", b"attachment;modification-date=\"Tue, 14 Jan 2020 00:00:00 GMT\"", Absent),
    ("dispext", b"x-download", Absent),
    ("dispextbadfn", b"attachment;meta=\"filename=bait\"", Absent),
    ("attwithisofn2231iso", b"attachment;filename*=Iso-8859-1''a%F1", Name("añ")),
    ("attwithfn2231utf8", b"attachment;filename*=utf-8''a%c3%b1", Name("añ")),
    ("attwithfn2231noc", b"attachment;filename*=''%C3%B1", Invalid),
    ("attwithfn2231utf8comp", b"attachment;filename*=UTF-8''n%CC%83", Name("ñ")),
    ("attwithfn2231ws1", b"attachment;filename *=UTF-8''%C3%B1", Invalid),
    ("attwithfn2231ws2", b"attachment;filename*= UTF-8''%C3%B1", Name("ñ")),
    ("attwithfn2231ws3", b"attachment;filename* =UTF-8''%C3%B1", Name("ñ")),
    ("attwithfn2231quot", b"attachment;filename*=\"UTF-8''%C3%B1\"", Invalid),
    ("attwithfn2231quot2", b"attachment;filename*=\"raw%2Etxt\"", Invalid),
    ("attwithfn2231singleqmissing", b"attachment;filename*=UTF-8'file", Invalid),
    ("attwithfn2231nbadpct1", b"attachment;filename*=UTF-8''end%", Invalid),
    ("attwithfn2231nbadpct2", b"attachment;filename*=UTF-8''%QQ", Invalid),
    ("attwithfn2231dpct", b"attachment;filename*=UTF-8''%2542", Name("%42")),
    ("attwithfn2231abspathdisguised", b"attachment;filename*=UTF-8''%5Chidden.csv", Path("\\hidden.csv", "hidden.csv")),
    ("attfncont", b"attachment;filename*0=ab;filename*1=cd", Segments),
    ("attfncontqs", b"attachment;filename*0=\"ab\";filename*1=\"\\c\\d\"", Segments),
    ("attfncontenc", b"attachment;filename*0*=UTF-8''%23;filename*1=x", Segments),
    ("attfncontlz", b"attachment;filename*0=x;filename*01=y", Segments),
    ("attfncontnc", b"attachment;filename*0=x;filename*2=y", Segments),
    ("attfnconts1", b"attachment;filename*1=x;filename*2=y", Segments),
    ("attfncontord", b"attachment;filename*1=y;filename*0=x", Segments),
    ("attfnboth", b"attachment;filename=n;filename*=UTF-8''%C3%B1", Name("ñ")),
    ("attfnboth2", b"attachment;filename*=UTF-8''%C3%B1;filename=n", Name("ñ")),
    ("attfnboth3", b"attachment;filename*0*=ISO-8859-15''%A4;filename*=ISO-8859-1''%A3", Name("£")),
    ("attnewandfn", b"attachment;private=1;filename=\"ok\"", Name("ok")),
    ("attrfc2047token", b"attachment;filename==?UTF-8?Q?abc?=", Invalid),
    ("attrfc2047quoted", b"attachment;filename=\"=?UTF-8?Q?abc?=\"", Name("=?UTF-8?Q?abc?=")),
    ("attwithfn2231utf8-bad", b"attachment;filename*=ISO-8859-1''%C3%A4", Name("Ã¤")),
    ("attwithfn2231iso-bad", b"attachment;filename*=UTF-8''%E4", BadUtf8),
];
