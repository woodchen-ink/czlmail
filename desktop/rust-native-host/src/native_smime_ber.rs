//! Outlook and Apple Mail encode SignedData as indefinite-length BER
//! (30 80 ... 00 00), sometimes only in inner layers. `ber_to_der` rewrites
//! indefinite lengths as definite ones and merges segmented OCTET STRINGs.
//! Parts that are already DER (certificates, signed attributes) are kept
//! byte for byte, so their signatures and digests are unaffected.
//! Port of the legacy `internal/smime/ber.go`.

const MAX_DEPTH:usize=64;

pub(crate) fn ber_to_der(input:&[u8])->Option<Vec<u8>> {
    let (out,rest,_)=element(input,0)?;
    // Only zero padding may follow the signature.
    if rest.iter().any(|&byte| byte!=0) {return None;}
    Some(out)
}

/// Converts the element at the start of `b`; the flag reports whether the
/// output differs from the input.
fn element(b:&[u8],depth:usize)->Option<(Vec<u8>,&[u8],bool)> {
    if depth>MAX_DEPTH||b.len()<2 {return None;}
    let mut i=1;
    if b[0]&0x1f==0x1f {
        loop {
            let byte=*b.get(i)?;
            i+=1;
            if byte&0x80==0 {break;}
        }
    }
    let tag=&b[..i];
    let constructed=b[0]&0x20!=0;
    let mut len=usize::from(*b.get(i)?);
    i+=1;
    let indefinite=len==0x80;
    if indefinite&&!constructed {return None;}
    if len>0x80 {
        let n=len&0x7f;
        if n>4||i+n>b.len() {return None;}
        len=0;
        for &byte in &b[i..i+n] {len=len<<8|usize::from(byte);}
        i+=n;
    }
    let mut body;
    let mut after;
    if indefinite {
        body=&b[i..];
        after=&b[b.len()..];
    } else {
        let end=i.checked_add(len)?;
        if end>b.len() {return None;}
        body=&b[i..end];
        after=&b[end..];
        if !constructed {return Some((b[..end].to_vec(),after,false));}
    }
    let mut children=Vec::new();
    let mut changed=false;
    loop {
        if indefinite {
            if body.len()<2 {return None;}
            if body[0]==0&&body[1]==0 {after=&body[2..];break;}
        } else if body.is_empty() {break;}
        let (child,rest,child_changed)=element(body,depth+1)?;
        children.push(child);
        changed|=child_changed;
        body=rest;
    }
    if b[0]==0x24 {
        // Segmented OCTET STRING: DER requires a single primitive 0x04.
        let mut content=Vec::new();
        for child in &children {
            if child.first()!=Some(&0x04) {return None;}
            content.extend_from_slice(der_content(child)?);
        }
        return Some((encode(&[0x04],&content),after,true));
    }
    if !indefinite&&!changed {return Some((b[..b.len()-after.len()].to_vec(),after,false));}
    Some((encode(tag,&children.concat()),after,true))
}

/// Content of a single-byte-tag, definite-length DER element.
fn der_content(b:&[u8])->Option<&[u8]> {
    let (tlv,rest)=read_tlv(b)?;
    rest.is_empty().then_some(tlv.content)
}

pub(crate) fn encode(tag:&[u8],content:&[u8])->Vec<u8> {
    let mut out=tag.to_vec();
    let n=content.len();
    if n<0x80 {
        out.push(n as u8);
    } else {
        let be=n.to_be_bytes();
        let start=be.iter().position(|&b| b!=0).unwrap_or(be.len()-1);
        out.push(0x80|(be.len()-start) as u8);
        out.extend_from_slice(&be[start..]);
    }
    out.extend_from_slice(content);
    out
}

/// One DER element with a single-byte tag and a definite length.
pub(crate) struct Tlv<'a> {pub tag:u8,pub full:&'a [u8],pub content:&'a [u8]}

pub(crate) fn read_tlv(b:&[u8])->Option<(Tlv<'_>,&[u8])> {
    let (&tag,rest)=b.split_first()?;
    if tag&0x1f==0x1f {return None;}
    let (&first,mut rest)=rest.split_first()?;
    let len=if first<0x80 {usize::from(first)} else {
        let n=usize::from(first&0x7f);
        if n==0||n>4||rest.len()<n {return None;}
        let mut len=0usize;
        for &byte in &rest[..n] {len=len<<8|usize::from(byte);}
        rest=&rest[n..];
        len
    };
    if rest.len()<len {return None;}
    let header=b.len()-rest.len();
    Some((Tlv{tag,full:&b[..header+len],content:&rest[..len]},&rest[len..]))
}

/// Splits the content of a constructed element into its children.
pub(crate) fn children(mut content:&[u8])->Option<Vec<Tlv<'_>>> {
    let mut out=Vec::new();
    while !content.is_empty() {
        let (tlv,rest)=read_tlv(content)?;
        out.push(tlv);
        content=rest;
    }
    Some(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Rewrites the first `levels` layers of constructed elements as
    /// indefinite-length BER, like Outlook / Apple Mail, and splits OCTET
    /// STRINGs into two segments (0x24) to exercise merging.
    pub(crate) fn to_indefinite(mut der:&[u8],levels:usize)->Vec<u8> {
        let mut out=Vec::new();
        while !der.is_empty() {
            let (tlv,rest)=read_tlv(der).expect("test DER");
            match tlv.tag {
                tag if tag&0x20!=0&&levels>0=>{
                    out.extend_from_slice(&[tag,0x80]);
                    out.extend(to_indefinite(tlv.content,levels-1));
                    out.extend_from_slice(&[0,0]);
                }
                0x04 if tlv.content.len()>1&&levels>0=>{
                    let half=tlv.content.len()/2;
                    out.extend_from_slice(&[0x24,0x80]);
                    out.extend(encode(&[0x04],&tlv.content[..half]));
                    out.extend(encode(&[0x04],&tlv.content[half..]));
                    out.extend_from_slice(&[0,0]);
                }
                _=>out.extend_from_slice(tlv.full),
            }
            der=rest;
        }
        out
    }

    #[test]
    fn native_smime_ber_rejects_malformed() {
        for bad in [&[0x30,0x80,0x02,0x01,0x01][..],&[0x04,0x80,0,0],&[0x30,0x05,0x02]] {
            assert!(ber_to_der(bad).is_none(),"{bad:02x?}: want error");
        }
    }

    #[test]
    fn native_smime_ber_keeps_der_and_merges_segments() {
        let der=[0x30,0x08,0x02,0x01,0x01,0x04,0x03,1,2,3];
        assert_eq!(ber_to_der(&der).as_deref(),Some(&der[..]));
        for levels in 0..=4 {
            assert_eq!(ber_to_der(&to_indefinite(&der,levels)).as_deref(),Some(&der[..]),"levels {levels}");
        }
        // Zero padding after the element is tolerated.
        let mut padded=der.to_vec();
        padded.extend_from_slice(&[0,0]);
        assert_eq!(ber_to_der(&padded).as_deref(),Some(&der[..]));
    }
}
