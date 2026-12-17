"""macOS 15+ memory-only P12 signing. Uses Apple signing SPI; no trust/keychain writes."""
import ctypes as C
import hashlib
import platform
import struct
from pathlib import Path

P=C.c_void_p
CF=C.CDLL('/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation')
SEC=C.CDLL('/System/Library/Frameworks/Security.framework/Security')
def api(lib,name,result,args):
 f=getattr(lib,name);f.restype=result;f.argtypes=args;return f
string=api(CF,'CFStringCreateWithCString',P,[P,C.c_char_p,C.c_uint32])
number=api(CF,'CFNumberCreate',P,[P,C.c_int,P])
data=api(CF,'CFDataCreate',P,[P,P,C.c_long])
url=api(CF,'CFURLCreateFromFileSystemRepresentation',P,[P,C.c_char_p,C.c_long,C.c_bool])
dictionary=api(CF,'CFDictionaryCreate',P,[P,P,P,C.c_long,P,P])
release=api(CF,'CFRelease',None,[P])
count=api(CF,'CFArrayGetCount',C.c_long,[P])
item=api(CF,'CFArrayGetValueAtIndex',P,[P,C.c_long])
length=api(CF,'CFDataGetLength',C.c_long,[P])
bytesptr=api(CF,'CFDataGetBytePtr',P,[P])
getvalue=api(CF,'CFDictionaryGetValue',P,[P,P])
importp12=api(SEC,'SecPKCS12Import',C.c_int,[P,P,C.POINTER(P)])
certificate=api(SEC,'SecIdentityCopyCertificate',C.c_int,[P,C.POINTER(P)])
privatekey=api(SEC,'SecIdentityCopyPrivateKey',C.c_int,[P,C.POINTER(P)])
certdata=api(SEC,'SecCertificateCopyData',P,[P])
staticcode=api(SEC,'SecStaticCodeCreateWithPath',C.c_int,[P,C.c_uint32,C.POINTER(P)])
createsigner=api(SEC,'SecCodeSignerCreate',C.c_int,[P,C.c_uint32,C.POINTER(P)])
sign=api(SEC,'SecCodeSignerAddSignatureWithErrors',C.c_int,[P,P,C.c_uint32,C.POINTER(P)])
def const(name):return P.in_dll(SEC,name).value
def cfconst(name):return P.in_dll(CF,name).value
def status(value,operation):
 if value:raise RuntimeError('%s: OSStatus %d'%(operation,value))

class Objects:
 def __init__(self):self.owned=[]
 def keep(self,value):
  if not value:raise RuntimeError('CoreFoundation allocation failed')
  self.owned.append(value);return value
 def text(self,value):return self.keep(string(None,value.encode(),0x08000100))
 def num(self,value):
  n=C.c_int64(value);return self.keep(number(None,4,C.byref(n)))
 def dict(self,pairs):
  keys=(P*len(pairs))(*[k for k,v in pairs]);values=(P*len(pairs))(*[v for k,v in pairs])
  return self.keep(dictionary(None,keys,values,len(pairs),C.addressof((C.c_byte*1).in_dll(CF,'kCFTypeDictionaryKeyCallBacks')),C.addressof((C.c_byte*1).in_dll(CF,'kCFTypeDictionaryValueCallBacks'))))
 def close(self):
  for value in reversed(self.owned):release(value)

def sign_object(p12,password_file,target,identifier,pin_sha256,entitlements=None,preserve=False):
 """Import into process memory only; select exactly one full DER SHA256 match."""
 if platform.system()!="Darwin" or int(platform.mac_ver()[0].split(".")[0])<15:raise RuntimeError("Memory-only P12 import requires macOS 15+")
 o=Objects()
 try:
  for secret_file in (p12,password_file):
   if Path(secret_file).stat().st_mode & 0o077:raise ValueError('Secret files must be mode 600 or stricter')
  raw=Path(p12).read_bytes();blob=o.keep(data(None,raw,len(raw)))
  password=Path(password_file).read_text().rstrip('\n')
  if not password or '\n' in password or '\0' in password:raise ValueError('Password file must contain one nonempty line')
  options=o.dict([(const('kSecImportExportPassphrase'),o.text(password)),(const('kSecImportToMemoryOnly'),cfconst('kCFBooleanTrue'))])
  found=P();status(importp12(blob,options,C.byref(found)),'SecPKCS12Import(memory only)');o.keep(found.value)
  identities=[getvalue(item(found,i),const('kSecImportItemIdentity')) for i in range(count(found))]
  matches=[]
  for identity in identities:
   if not identity:raise ValueError('PKCS12 item has no identity')
   cert=P();status(certificate(identity,C.byref(cert)),'SecIdentityCopyCertificate');o.keep(cert.value)
   der=o.keep(certdata(cert));raw=C.string_at(bytesptr(der),length(der))
   if hashlib.sha256(raw).hexdigest()==pin_sha256:matches.append(identity)
  if len(matches)!=1:raise ValueError('Expected one identity matching pinned DER SHA256')
  identity=matches[0];key=P();status(privatekey(identity,C.byref(key)),'SecIdentityCopyPrivateKey');o.keep(key.value)
  pairs=[(const('kSecCodeSignerIdentity'),identity),(const('kSecCodeSignerIdentifier'),o.text(identifier)),(const('kSecCodeSignerRequireTimestamp'),cfconst('kCFBooleanFalse'))]
  if preserve:pairs.append((const('kSecCodeSignerPreserveMetadata'),o.num((1<<4)|(1<<8))))
  if entitlements is not None:
   raw=Path(entitlements).read_bytes();raw=struct.pack('>II',0xfade7171,len(raw)+8)+raw;ent=o.keep(data(None,raw,len(raw)));pairs.append((const('kSecCodeSignerEntitlements'),ent))
  parameters=o.dict(pairs);signer=P();status(createsigner(parameters,1<<9,C.byref(signer)),'SecCodeSignerCreate');o.keep(signer.value)
  target=str(Path(target).resolve(strict=True)).encode();targeturl=o.keep(url(None,target,len(target),False));code=P();status(staticcode(targeturl,0,C.byref(code)),'SecStaticCodeCreateWithPath');o.keep(code.value)
  error=P();result=sign(signer,code,0,C.byref(error))
  if error.value:o.keep(error.value)
  status(result,'SecCodeSignerAddSignatureWithErrors')
 finally:o.close()
