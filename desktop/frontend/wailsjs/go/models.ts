export namespace capability {
	
	export class Features {
	    submission: boolean;
	    maxDelayedSend: number;
	    calendars: boolean;
	    contacts: boolean;
	    files: boolean;
	    sieve: boolean;
	    vacation: boolean;
	    directory: boolean;
	    calendarParse: boolean;
	    contactParse: boolean;
	
	    static createFrom(source: any = {}) {
	        return new Features(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.submission = source["submission"];
	        this.maxDelayedSend = source["maxDelayedSend"];
	        this.calendars = source["calendars"];
	        this.contacts = source["contacts"];
	        this.files = source["files"];
	        this.sieve = source["sieve"];
	        this.vacation = source["vacation"];
	        this.directory = source["directory"];
	        this.calendarParse = source["calendarParse"];
	        this.contactParse = source["contactParse"];
	    }
	}

}

export namespace main {
	
	export class AIConfig {
	    enabled: boolean;
	    baseUrl: string;
	    model: string;
	    translateLang: string;
	    hasKey: boolean;
	    reasoningTranslate: string;
	    reasoningWrite: string;
	
	    static createFrom(source: any = {}) {
	        return new AIConfig(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.enabled = source["enabled"];
	        this.baseUrl = source["baseUrl"];
	        this.model = source["model"];
	        this.translateLang = source["translateLang"];
	        this.hasKey = source["hasKey"];
	        this.reasoningTranslate = source["reasoningTranslate"];
	        this.reasoningWrite = source["reasoningWrite"];
	    }
	}
	export class AIRequest {
	    kind: string;
	    accountId: string;
	    emailId: string;
	    text: string;
	    language: string;
	
	    static createFrom(source: any = {}) {
	        return new AIRequest(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.kind = source["kind"];
	        this.accountId = source["accountId"];
	        this.emailId = source["emailId"];
	        this.text = source["text"];
	        this.language = source["language"];
	    }
	}
	export class AccountLook {
	    name?: string;
	    color?: string;
	
	    static createFrom(source: any = {}) {
	        return new AccountLook(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.name = source["name"];
	        this.color = source["color"];
	    }
	}
	export class SmimeChoice {
	    thumbprint: string;
	    auto: boolean;
	
	    static createFrom(source: any = {}) {
	        return new SmimeChoice(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.thumbprint = source["thumbprint"];
	        this.auto = source["auto"];
	    }
	}
	export class AppSettings {
	    trustAddressBookSenders: boolean;
	    senderAvatars: boolean;
	    notifyMail: boolean;
	    notifyEvents: boolean;
	    notifyTasks: boolean;
	    taskFlags: boolean;
	    markRead: string;
	    meetingSuggestions: boolean;
	    conversationView: boolean;
	    listDateGroups: boolean;
	    signatureSeparator: boolean;
	    readReceiptDefault: boolean;
	    warnEmptySubject: boolean;
	    warnMissingAttachment: boolean;
	    defaultIdentities: Record<string, string>;
	    defaultComposeAccount: string;
	    mutedMailAccounts: string[];
	    unifiedExcludedAccounts: string[];
	    smimeSigning: Record<string, SmimeChoice>;
	    contactNameOrder: string;
	    contactSortOrder: string;
	
	    static createFrom(source: any = {}) {
	        return new AppSettings(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.trustAddressBookSenders = source["trustAddressBookSenders"];
	        this.senderAvatars = source["senderAvatars"];
	        this.notifyMail = source["notifyMail"];
	        this.notifyEvents = source["notifyEvents"];
	        this.notifyTasks = source["notifyTasks"];
	        this.taskFlags = source["taskFlags"];
	        this.markRead = source["markRead"];
	        this.meetingSuggestions = source["meetingSuggestions"];
	        this.conversationView = source["conversationView"];
	        this.listDateGroups = source["listDateGroups"];
	        this.signatureSeparator = source["signatureSeparator"];
	        this.readReceiptDefault = source["readReceiptDefault"];
	        this.warnEmptySubject = source["warnEmptySubject"];
	        this.warnMissingAttachment = source["warnMissingAttachment"];
	        this.defaultIdentities = source["defaultIdentities"];
	        this.defaultComposeAccount = source["defaultComposeAccount"];
	        this.mutedMailAccounts = source["mutedMailAccounts"];
	        this.unifiedExcludedAccounts = source["unifiedExcludedAccounts"];
	        this.smimeSigning = this.convertValues(source["smimeSigning"], SmimeChoice, true);
	        this.contactNameOrder = source["contactNameOrder"];
	        this.contactSortOrder = source["contactSortOrder"];
	    }
	
		convertValues(a: any, classs: any, asMap: boolean = false): any {
		    if (!a) {
		        return a;
		    }
		    if (a.slice && a.map) {
		        return (a as any[]).map(elem => this.convertValues(elem, classs));
		    } else if ("object" === typeof a) {
		        if (asMap) {
		            for (const key of Object.keys(a)) {
		                a[key] = new classs(a[key]);
		            }
		            return a;
		        }
		        return new classs(a);
		    }
		    return a;
		}
	}
	export class AttachmentRef {
	    blobId: string;
	    type: string;
	    name: string;
	    cid: string;
	
	    static createFrom(source: any = {}) {
	        return new AttachmentRef(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.blobId = source["blobId"];
	        this.type = source["type"];
	        this.name = source["name"];
	        this.cid = source["cid"];
	    }
	}
	export class Attendee {
	    name: string;
	    email: string;
	
	    static createFrom(source: any = {}) {
	        return new Attendee(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.name = source["name"];
	        this.email = source["email"];
	    }
	}
	export class Identity {
	    id: string;
	    name: string;
	    email: string;
	    textSignature: string;
	    htmlSignature: string;
	
	    static createFrom(source: any = {}) {
	        return new Identity(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.id = source["id"];
	        this.name = source["name"];
	        this.email = source["email"];
	        this.textSignature = source["textSignature"];
	        this.htmlSignature = source["htmlSignature"];
	    }
	}
	export class ComposeIdentityGroup {
	    accountId: string;
	    accountName: string;
	    signIn: string;
	    username: string;
	    server: string;
	    primary: boolean;
	    identities: Identity[];
	
	    static createFrom(source: any = {}) {
	        return new ComposeIdentityGroup(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.accountId = source["accountId"];
	        this.accountName = source["accountName"];
	        this.signIn = source["signIn"];
	        this.username = source["username"];
	        this.server = source["server"];
	        this.primary = source["primary"];
	        this.identities = this.convertValues(source["identities"], Identity);
	    }
	
		convertValues(a: any, classs: any, asMap: boolean = false): any {
		    if (!a) {
		        return a;
		    }
		    if (a.slice && a.map) {
		        return (a as any[]).map(elem => this.convertValues(elem, classs));
		    } else if ("object" === typeof a) {
		        if (asMap) {
		            for (const key of Object.keys(a)) {
		                a[key] = new classs(a[key]);
		            }
		            return a;
		        }
		        return new classs(a);
		    }
		    return a;
		}
	}
	export class ComposeRequest {
	    accountId: string;
	    identityId: string;
	    to: store.Address[];
	    cc: store.Address[];
	    bcc: store.Address[];
	    subject: string;
	    textBody: string;
	    htmlBody: string;
	    inReplyTo: string;
	    references: string[];
	    attachments: AttachmentRef[];
	    draftId: string;
	    draftAccountId: string;
	    requestReadReceipt: boolean;
	    sendAt: string;
	    sendSeparately: boolean;
	    sign: boolean;
	
	    static createFrom(source: any = {}) {
	        return new ComposeRequest(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.accountId = source["accountId"];
	        this.identityId = source["identityId"];
	        this.to = this.convertValues(source["to"], store.Address);
	        this.cc = this.convertValues(source["cc"], store.Address);
	        this.bcc = this.convertValues(source["bcc"], store.Address);
	        this.subject = source["subject"];
	        this.textBody = source["textBody"];
	        this.htmlBody = source["htmlBody"];
	        this.inReplyTo = source["inReplyTo"];
	        this.references = source["references"];
	        this.attachments = this.convertValues(source["attachments"], AttachmentRef);
	        this.draftId = source["draftId"];
	        this.draftAccountId = source["draftAccountId"];
	        this.requestReadReceipt = source["requestReadReceipt"];
	        this.sendAt = source["sendAt"];
	        this.sendSeparately = source["sendSeparately"];
	        this.sign = source["sign"];
	    }
	
		convertValues(a: any, classs: any, asMap: boolean = false): any {
		    if (!a) {
		        return a;
		    }
		    if (a.slice && a.map) {
		        return (a as any[]).map(elem => this.convertValues(elem, classs));
		    } else if ("object" === typeof a) {
		        if (asMap) {
		            for (const key of Object.keys(a)) {
		                a[key] = new classs(a[key]);
		            }
		            return a;
		        }
		        return new classs(a);
		    }
		    return a;
		}
	}
	export class ContactAddress {
	    key?: string;
	    street: string;
	    locality: string;
	    region: string;
	    postcode: string;
	    country: string;
	    context: string;
	    full: string;
	
	    static createFrom(source: any = {}) {
	        return new ContactAddress(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.key = source["key"];
	        this.street = source["street"];
	        this.locality = source["locality"];
	        this.region = source["region"];
	        this.postcode = source["postcode"];
	        this.country = source["country"];
	        this.context = source["context"];
	        this.full = source["full"];
	    }
	}
	export class ContactDate {
	    key?: string;
	    kind: string;
	    date: string;
	
	    static createFrom(source: any = {}) {
	        return new ContactDate(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.key = source["key"];
	        this.kind = source["kind"];
	        this.date = source["date"];
	    }
	}
	export class ContactField {
	    key?: string;
	    value: string;
	    context: string;
	    feature: string;
	    label: string;
	
	    static createFrom(source: any = {}) {
	        return new ContactField(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.key = source["key"];
	        this.value = source["value"];
	        this.context = source["context"];
	        this.feature = source["feature"];
	        this.label = source["label"];
	    }
	}
	export class ContactExtra {
	    name: string;
	    detail: string;
	    value: string;

	    static createFrom(source: any = {}) {
	        return new ContactExtra(source);
	    }

	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.name = source["name"];
	        this.detail = source["detail"];
	        this.value = source["value"];
	    }
	}
	export class ContactInfo {
	    key?: string;
	    kind: string;
	    value: string;
	    level: string;
	
	    static createFrom(source: any = {}) {
	        return new ContactInfo(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.key = source["key"];
	        this.kind = source["kind"];
	        this.value = source["value"];
	        this.level = source["level"];
	    }
	}
	export class ContactLanguage {
	    key?: string;
	    language: string;

	    static createFrom(source: any = {}) {
	        return new ContactLanguage(source);
	    }

	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.key = source["key"];
	        this.language = source["language"];
	    }
	}
	export class ContactRelation {
	    key?: string;
	    value: string;
	    relation: string;
	    contactId?: string;

	    static createFrom(source: any = {}) {
	        return new ContactRelation(source);
	    }

	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.key = source["key"];
	        this.value = source["value"];
	        this.relation = source["relation"];
	        this.contactId = source["contactId"];
	    }
	}
	export class ContactService {
	    key?: string;
	    service: string;
	    uri: string;
	    label: string;
	    link?: boolean;
	
	    static createFrom(source: any = {}) {
	        return new ContactService(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.key = source["key"];
	        this.service = source["service"];
	        this.uri = source["uri"];
	        this.label = source["label"];
	        this.link = source["link"];
	    }
	}
	export class ContactForm {
	    accountId: string;
	    id: string;
	    uid: string;
	    addressBookId: string;
	    kind: string;
	    prefix: string;
	    given: string;
	    middle: string;
	    surname: string;
	    suffix: string;
	    nickname: string;
	    fullName: string;
	    phoneticGiven: string;
	    phoneticSurname: string;
	    organization: string;
	    department: string;
	    jobTitle: string;
	    role: string;
	    emails: ContactField[];
	    phones: ContactField[];
	    addresses: ContactAddress[];
	    onlineServices: ContactService[];
	    anniversaries: ContactDate[];
	    personalInfo: ContactInfo[];
	    related: ContactRelation[];
	    languages: ContactLanguage[];
	    keywords: string[];
	    notes: string;
	    photo: string;
	    photoUrl: string;
	    photoChanged: boolean;
	    memberIds: string[];
	    displayName: string;
	    readOnly: boolean;
	    extras?: ContactExtra[];
	
	    static createFrom(source: any = {}) {
	        return new ContactForm(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.accountId = source["accountId"];
	        this.id = source["id"];
	        this.uid = source["uid"];
	        this.addressBookId = source["addressBookId"];
	        this.kind = source["kind"];
	        this.prefix = source["prefix"];
	        this.given = source["given"];
	        this.middle = source["middle"];
	        this.surname = source["surname"];
	        this.suffix = source["suffix"];
	        this.nickname = source["nickname"];
	        this.fullName = source["fullName"];
	        this.phoneticGiven = source["phoneticGiven"];
	        this.phoneticSurname = source["phoneticSurname"];
	        this.organization = source["organization"];
	        this.department = source["department"];
	        this.jobTitle = source["jobTitle"];
	        this.role = source["role"];
	        this.emails = this.convertValues(source["emails"], ContactField);
	        this.phones = this.convertValues(source["phones"], ContactField);
	        this.addresses = this.convertValues(source["addresses"], ContactAddress);
	        this.onlineServices = this.convertValues(source["onlineServices"], ContactService);
	        this.anniversaries = this.convertValues(source["anniversaries"], ContactDate);
	        this.personalInfo = this.convertValues(source["personalInfo"], ContactInfo);
	        this.related = this.convertValues(source["related"], ContactRelation);
	        this.languages = this.convertValues(source["languages"], ContactLanguage);
	        this.keywords = source["keywords"];
	        this.notes = source["notes"];
	        this.photo = source["photo"];
	        this.photoUrl = source["photoUrl"];
	        this.photoChanged = source["photoChanged"];
	        this.memberIds = source["memberIds"];
	        this.displayName = source["displayName"];
	        this.readOnly = source["readOnly"];
	        this.extras = this.convertValues(source["extras"], ContactExtra);
	    }
	
		convertValues(a: any, classs: any, asMap: boolean = false): any {
		    if (!a) {
		        return a;
		    }
		    if (a.slice && a.map) {
		        return (a as any[]).map(elem => this.convertValues(elem, classs));
		    } else if ("object" === typeof a) {
		        if (asMap) {
		            for (const key of Object.keys(a)) {
		                a[key] = new classs(a[key]);
		            }
		            return a;
		        }
		        return new classs(a);
		    }
		    return a;
		}
	}
	
	
	export class CorrespondencePage {
	    emails: store.EmailSummary[];
	    total: number;
	
	    static createFrom(source: any = {}) {
	        return new CorrespondencePage(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.emails = this.convertValues(source["emails"], store.EmailSummary);
	        this.total = source["total"];
	    }
	
		convertValues(a: any, classs: any, asMap: boolean = false): any {
		    if (!a) {
		        return a;
		    }
		    if (a.slice && a.map) {
		        return (a as any[]).map(elem => this.convertValues(elem, classs));
		    } else if ("object" === typeof a) {
		        if (asMap) {
		            for (const key of Object.keys(a)) {
		                a[key] = new classs(a[key]);
		            }
		            return a;
		        }
		        return new classs(a);
		    }
		    return a;
		}
	}
	export class Participant {
	    id: string;
	    name: string;
	    email: string;
	    status: string;
	    role: string;
	
	    static createFrom(source: any = {}) {
	        return new Participant(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.id = source["id"];
	        this.name = source["name"];
	        this.email = source["email"];
	        this.status = source["status"];
	        this.role = source["role"];
	    }
	}
	export class Recurrence {
	    frequency: string;
	    interval: number;
	    count: number;
	    until: string;
	    byDay: string[];
	    complex: boolean;
	
	    static createFrom(source: any = {}) {
	        return new Recurrence(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.frequency = source["frequency"];
	        this.interval = source["interval"];
	        this.count = source["count"];
	        this.until = source["until"];
	        this.byDay = source["byDay"];
	        this.complex = source["complex"];
	    }
	}
	export class EventDetail {
	    accountId: string;
	    id: string;
	    calendarId: string;
	    title: string;
	    description: string;
	    location: string;
	    start: string;
	    end: string;
	    allDay: boolean;
	    timeZone: string;
	    recurrence?: Recurrence;
	    alertMinutes: number[];
	    participants: Participant[];
	    readOnly: boolean;
	    virtualLocation: string;
	    organizer: string;
	    isOrganizer: boolean;
	    myStatus: string;
	
	    static createFrom(source: any = {}) {
	        return new EventDetail(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.accountId = source["accountId"];
	        this.id = source["id"];
	        this.calendarId = source["calendarId"];
	        this.title = source["title"];
	        this.description = source["description"];
	        this.location = source["location"];
	        this.start = source["start"];
	        this.end = source["end"];
	        this.allDay = source["allDay"];
	        this.timeZone = source["timeZone"];
	        this.recurrence = this.convertValues(source["recurrence"], Recurrence);
	        this.alertMinutes = source["alertMinutes"];
	        this.participants = this.convertValues(source["participants"], Participant);
	        this.readOnly = source["readOnly"];
	        this.virtualLocation = source["virtualLocation"];
	        this.organizer = source["organizer"];
	        this.isOrganizer = source["isOrganizer"];
	        this.myStatus = source["myStatus"];
	    }
	
		convertValues(a: any, classs: any, asMap: boolean = false): any {
		    if (!a) {
		        return a;
		    }
		    if (a.slice && a.map) {
		        return (a as any[]).map(elem => this.convertValues(elem, classs));
		    } else if ("object" === typeof a) {
		        if (asMap) {
		            for (const key of Object.keys(a)) {
		                a[key] = new classs(a[key]);
		            }
		            return a;
		        }
		        return new classs(a);
		    }
		    return a;
		}
	}
	export class EventInput {
	    accountId: string;
	    id: string;
	    calendarId: string;
	    title: string;
	    description: string;
	    location: string;
	    start: string;
	    end: string;
	    allDay: boolean;
	    timeZone: string;
	    recurrence?: Recurrence;
	    alertMinutes: number[];
	    scope: string;
	    recurrenceId: string;
	    virtualLocation: string;
	    attendees: Attendee[];
	
	    static createFrom(source: any = {}) {
	        return new EventInput(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.accountId = source["accountId"];
	        this.id = source["id"];
	        this.calendarId = source["calendarId"];
	        this.title = source["title"];
	        this.description = source["description"];
	        this.location = source["location"];
	        this.start = source["start"];
	        this.end = source["end"];
	        this.allDay = source["allDay"];
	        this.timeZone = source["timeZone"];
	        this.recurrence = this.convertValues(source["recurrence"], Recurrence);
	        this.alertMinutes = source["alertMinutes"];
	        this.scope = source["scope"];
	        this.recurrenceId = source["recurrenceId"];
	        this.virtualLocation = source["virtualLocation"];
	        this.attendees = this.convertValues(source["attendees"], Attendee);
	    }
	
		convertValues(a: any, classs: any, asMap: boolean = false): any {
		    if (!a) {
		        return a;
		    }
		    if (a.slice && a.map) {
		        return (a as any[]).map(elem => this.convertValues(elem, classs));
		    } else if ("object" === typeof a) {
		        if (asMap) {
		            for (const key of Object.keys(a)) {
		                a[key] = new classs(a[key]);
		            }
		            return a;
		        }
		        return new classs(a);
		    }
		    return a;
		}
	}
	export class EventOccurrence {
	    accountId: string;
	    eventId: string;
	    recurrenceId: string;
	    title: string;
	    location: string;
	    // Go type: time
	    start: any;
	    // Go type: time
	    end: any;
	    allDay: boolean;
	    calendarIds: string[];
	    recurring: boolean;
	    status: string;
	
	    static createFrom(source: any = {}) {
	        return new EventOccurrence(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.accountId = source["accountId"];
	        this.eventId = source["eventId"];
	        this.recurrenceId = source["recurrenceId"];
	        this.title = source["title"];
	        this.location = source["location"];
	        this.start = this.convertValues(source["start"], null);
	        this.end = this.convertValues(source["end"], null);
	        this.allDay = source["allDay"];
	        this.calendarIds = source["calendarIds"];
	        this.recurring = source["recurring"];
	        this.status = source["status"];
	    }
	
		convertValues(a: any, classs: any, asMap: boolean = false): any {
		    if (!a) {
		        return a;
		    }
		    if (a.slice && a.map) {
		        return (a as any[]).map(elem => this.convertValues(elem, classs));
		    } else if ("object" === typeof a) {
		        if (asMap) {
		            for (const key of Object.keys(a)) {
		                a[key] = new classs(a[key]);
		            }
		            return a;
		        }
		        return new classs(a);
		    }
		    return a;
		}
	}
	export class FavoriteFolder {
	    accountId: string;
	    mailboxId: string;
	
	    static createFrom(source: any = {}) {
	        return new FavoriteFolder(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.accountId = source["accountId"];
	        this.mailboxId = source["mailboxId"];
	    }
	}
	export class FilterState {
	    managed: boolean;
	    rules: sieve.Rule[];
	    script: string;
	
	    static createFrom(source: any = {}) {
	        return new FilterState(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.managed = source["managed"];
	        this.rules = this.convertValues(source["rules"], sieve.Rule);
	        this.script = source["script"];
	    }
	
		convertValues(a: any, classs: any, asMap: boolean = false): any {
		    if (!a) {
		        return a;
		    }
		    if (a.slice && a.map) {
		        return (a as any[]).map(elem => this.convertValues(elem, classs));
		    } else if ("object" === typeof a) {
		        if (asMap) {
		            for (const key of Object.keys(a)) {
		                a[key] = new classs(a[key]);
		            }
		            return a;
		        }
		        return new classs(a);
		    }
		    return a;
		}
	}
	export class GatewayHint {
	    name: string;
	    adminUrl: string;
	
	    static createFrom(source: any = {}) {
	        return new GatewayHint(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.name = source["name"];
	        this.adminUrl = source["adminUrl"];
	    }
	}
	
	export class ExportResult {
	    path: string;
	    exported: number;
	    failed: number;
	    firstError: string;
	    cancelled: boolean;
	
	    static createFrom(source: any = {}) {
	        return new ExportResult(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.path = source["path"];
	        this.exported = source["exported"];
	        this.failed = source["failed"];
	        this.firstError = source["firstError"];
	        this.cancelled = source["cancelled"];
	    }
	}
	export class ImportResult {
	    imported: number;
	    failed: number;
	    firstError: string;
	
	    static createFrom(source: any = {}) {
	        return new ImportResult(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.imported = source["imported"];
	        this.failed = source["failed"];
	        this.firstError = source["firstError"];
	    }
	}
	export class IntegrationStatus {
	    platform: string;
	    supported: boolean;
	    autostart: boolean;
	    defaultMail: boolean;
	    defaultCalendar: boolean;
	    defaultEml: boolean;
	
	    static createFrom(source: any = {}) {
	        return new IntegrationStatus(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.platform = source["platform"];
	        this.supported = source["supported"];
	        this.autostart = source["autostart"];
	        this.defaultMail = source["defaultMail"];
	        this.defaultCalendar = source["defaultCalendar"];
	        this.defaultEml = source["defaultEml"];
	    }
	}
	export class Invite {
	    uid: string;
	    title: string;
	    start: string;
	    end: string;
	    allDay: boolean;
	    location: string;
	    organizer: string;
	    cancelled: boolean;
	    recurring: boolean;
	    attendees: Participant[];
	    eventId: string;
	    myStatus: string;
	
	    static createFrom(source: any = {}) {
	        return new Invite(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.uid = source["uid"];
	        this.title = source["title"];
	        this.start = source["start"];
	        this.end = source["end"];
	        this.allDay = source["allDay"];
	        this.location = source["location"];
	        this.organizer = source["organizer"];
	        this.cancelled = source["cancelled"];
	        this.recurring = source["recurring"];
	        this.attendees = this.convertValues(source["attendees"], Participant);
	        this.eventId = source["eventId"];
	        this.myStatus = source["myStatus"];
	    }
	
		convertValues(a: any, classs: any, asMap: boolean = false): any {
		    if (!a) {
		        return a;
		    }
		    if (a.slice && a.map) {
		        return (a as any[]).map(elem => this.convertValues(elem, classs));
		    } else if ("object" === typeof a) {
		        if (asMap) {
		            for (const key of Object.keys(a)) {
		                a[key] = new classs(a[key]);
		            }
		            return a;
		        }
		        return new classs(a);
		    }
		    return a;
		}
	}
	export class JournalConfig {
	    folder: string;
	    name: string;
	    template: string;
	
	    static createFrom(source: any = {}) {
	        return new JournalConfig(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.folder = source["folder"];
	        this.name = source["name"];
	        this.template = source["template"];
	    }
	}
	export class LibrarySignature {
	    id: string;
	    name: string;
	    html: string;
	
	    static createFrom(source: any = {}) {
	        return new LibrarySignature(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.id = source["id"];
	        this.name = source["name"];
	        this.html = source["html"];
	    }
	}
	export class LocalAttachment {
	    path: string;
	    revealed: boolean;
	
	    static createFrom(source: any = {}) {
	        return new LocalAttachment(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.path = source["path"];
	        this.revealed = source["revealed"];
	    }
	}
	export class MCPStatus {
	    enabled: boolean;
	    allowSend: boolean;
	    allowModify: boolean;
	    allowLocalFiles: boolean;
	    running: boolean;
	    url: string;
	    token: string;
	    executable: string;
	
	    static createFrom(source: any = {}) {
	        return new MCPStatus(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.enabled = source["enabled"];
	        this.allowSend = source["allowSend"];
	        this.allowModify = source["allowModify"];
	        this.allowLocalFiles = source["allowLocalFiles"];
	        this.running = source["running"];
	        this.url = source["url"];
	        this.token = source["token"];
	        this.executable = source["executable"];
	    }
	}
	export class MailSyncStatus {
	    running: boolean;
	    done: number;
	    total: number;
	    error: string;
	    pending: string[];
	
	    static createFrom(source: any = {}) {
	        return new MailSyncStatus(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.running = source["running"];
	        this.done = source["done"];
	        this.total = source["total"];
	        this.error = source["error"];
	        this.pending = source["pending"];
	    }
	}
	export class MessageTag {
	    keyword: string;
	    name: string;
	    color?: string;
	
	    static createFrom(source: any = {}) {
	        return new MessageTag(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.keyword = source["keyword"];
	        this.name = source["name"];
	        this.color = source["color"];
	    }
	}
	export class NoteDayItem {
	    vaultId: string;
	    id: string;
	    name: string;
	    path: string;
	    journal: boolean;
	
	    static createFrom(source: any = {}) {
	        return new NoteDayItem(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.vaultId = source["vaultId"];
	        this.id = source["id"];
	        this.name = source["name"];
	        this.path = source["path"];
	        this.journal = source["journal"];
	    }
	}
	export class NoteDay {
	    day: string;
	    notes: NoteDayItem[];
	
	    static createFrom(source: any = {}) {
	        return new NoteDay(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.day = source["day"];
	        this.notes = this.convertValues(source["notes"], NoteDayItem);
	    }
	
		convertValues(a: any, classs: any, asMap: boolean = false): any {
		    if (!a) {
		        return a;
		    }
		    if (a.slice && a.map) {
		        return (a as any[]).map(elem => this.convertValues(elem, classs));
		    } else if ("object" === typeof a) {
		        if (asMap) {
		            for (const key of Object.keys(a)) {
		                a[key] = new classs(a[key]);
		            }
		            return a;
		        }
		        return new classs(a);
		    }
		    return a;
		}
	}
	
	export class NoteLinkPreview {
	    entry: notes.Entry;
	    previewType: string;
	
	    static createFrom(source: any = {}) {
	        return new NoteLinkPreview(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.entry = this.convertValues(source["entry"], notes.Entry);
	        this.previewType = source["previewType"];
	    }
	
		convertValues(a: any, classs: any, asMap: boolean = false): any {
		    if (!a) {
		        return a;
		    }
		    if (a.slice && a.map) {
		        return (a as any[]).map(elem => this.convertValues(elem, classs));
		    } else if ("object" === typeof a) {
		        if (asMap) {
		            for (const key of Object.keys(a)) {
		                a[key] = new classs(a[key]);
		            }
		            return a;
		        }
		        return new classs(a);
		    }
		    return a;
		}
	}
	export class OpenRequest {
	    kind: string;
	    to: string;
	    cc: string;
	    bcc: string;
	    subject: string;
	    body: string;
	    path: string;
	    accountId: string;
	    id: string;
	
	    static createFrom(source: any = {}) {
	        return new OpenRequest(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.kind = source["kind"];
	        this.to = source["to"];
	        this.cc = source["cc"];
	        this.bcc = source["bcc"];
	        this.subject = source["subject"];
	        this.body = source["body"];
	        this.path = source["path"];
	        this.accountId = source["accountId"];
	        this.id = source["id"];
	    }
	}
	
	export class ProbeResult {
	    issuer: string;
	    supportsRegistration: boolean;
	    scopes: string[];
	
	    static createFrom(source: any = {}) {
	        return new ProbeResult(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.issuer = source["issuer"];
	        this.supportsRegistration = source["supportsRegistration"];
	        this.scopes = source["scopes"];
	    }
	}
	
	export class SavedDraft {
	    draftId: string;
	    attachments: AttachmentRef[];
	
	    static createFrom(source: any = {}) {
	        return new SavedDraft(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.draftId = source["draftId"];
	        this.attachments = this.convertValues(source["attachments"], AttachmentRef);
	    }
	
		convertValues(a: any, classs: any, asMap: boolean = false): any {
		    if (!a) {
		        return a;
		    }
		    if (a.slice && a.map) {
		        return (a as any[]).map(elem => this.convertValues(elem, classs));
		    } else if ("object" === typeof a) {
		        if (asMap) {
		            for (const key of Object.keys(a)) {
		                a[key] = new classs(a[key]);
		            }
		            return a;
		        }
		        return new classs(a);
		    }
		    return a;
		}
	}
	export class ScheduledItem {
	    submissionId: string;
	    emailId: string;
	    // Go type: time
	    sendAt: any;
	    subject: string;
	
	    static createFrom(source: any = {}) {
	        return new ScheduledItem(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.submissionId = source["submissionId"];
	        this.emailId = source["emailId"];
	        this.sendAt = this.convertValues(source["sendAt"], null);
	        this.subject = source["subject"];
	    }
	
		convertValues(a: any, classs: any, asMap: boolean = false): any {
		    if (!a) {
		        return a;
		    }
		    if (a.slice && a.map) {
		        return (a as any[]).map(elem => this.convertValues(elem, classs));
		    } else if ("object" === typeof a) {
		        if (asMap) {
		            for (const key of Object.keys(a)) {
		                a[key] = new classs(a[key]);
		            }
		            return a;
		        }
		        return new classs(a);
		    }
		    return a;
		}
	}
	export class SearchScope {
	    kind: string;
	    view: string;
	    accountId: string;
	    mailboxId: string;
	    from: string;
	    to: string;
	    subject: string;
	    body: string;
	    after: string;
	    before: string;
	    minSize: number;
	    maxSize: number;
	    unread: boolean;
	    read: boolean;
	    flagged: boolean;
	    attachment: boolean;
	    notKeywords: string[];
	
	    static createFrom(source: any = {}) {
	        return new SearchScope(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.kind = source["kind"];
	        this.view = source["view"];
	        this.accountId = source["accountId"];
	        this.mailboxId = source["mailboxId"];
	        this.from = source["from"];
	        this.to = source["to"];
	        this.subject = source["subject"];
	        this.body = source["body"];
	        this.after = source["after"];
	        this.before = source["before"];
	        this.minSize = source["minSize"];
	        this.maxSize = source["maxSize"];
	        this.unread = source["unread"];
	        this.read = source["read"];
	        this.flagged = source["flagged"];
	        this.attachment = source["attachment"];
	        this.notKeywords = source["notKeywords"];
	    }
	}
	export class SessionStatus {
	    configured: boolean;
	    connected: boolean;
	    username: string;
	    server: string;
	    authMethod: string;
	    signInRequired: boolean;
	    signInReason: string;
	    signedOut: boolean;
	
	    static createFrom(source: any = {}) {
	        return new SessionStatus(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.configured = source["configured"];
	        this.connected = source["connected"];
	        this.username = source["username"];
	        this.server = source["server"];
	        this.authMethod = source["authMethod"];
	        this.signInRequired = source["signInRequired"];
	        this.signInReason = source["signInReason"];
	        this.signedOut = source["signedOut"];
	    }
	}
	export class SignInHint {
	    name: string;
	    issuer: string;
	    clientId: string;
	    gateway?: GatewayHint;
	    source: string;
	
	    static createFrom(source: any = {}) {
	        return new SignInHint(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.name = source["name"];
	        this.issuer = source["issuer"];
	        this.clientId = source["clientId"];
	        this.gateway = this.convertValues(source["gateway"], GatewayHint);
	        this.source = source["source"];
	    }
	
		convertValues(a: any, classs: any, asMap: boolean = false): any {
		    if (!a) {
		        return a;
		    }
		    if (a.slice && a.map) {
		        return (a as any[]).map(elem => this.convertValues(elem, classs));
		    } else if ("object" === typeof a) {
		        if (asMap) {
		            for (const key of Object.keys(a)) {
		                a[key] = new classs(a[key]);
		            }
		            return a;
		        }
		        return new classs(a);
		    }
		    return a;
		}
	}
	export class SignInInfo {
	    id: string;
	    primary: boolean;
	    server: string;
	    username: string;
	    authMethod: string;
	    connected: boolean;
	    restoring: boolean;
	    signedOut: boolean;
	    signInRequired: boolean;
	    signInReason: string;
	    accounts: string[];
	
	    static createFrom(source: any = {}) {
	        return new SignInInfo(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.id = source["id"];
	        this.primary = source["primary"];
	        this.server = source["server"];
	        this.username = source["username"];
	        this.authMethod = source["authMethod"];
	        this.connected = source["connected"];
	        this.restoring = source["restoring"];
	        this.signedOut = source["signedOut"];
	        this.signInRequired = source["signInRequired"];
	        this.signInReason = source["signInReason"];
	        this.accounts = source["accounts"];
	    }
	}
	export class SignInSyncStatus {
	    state: string;
	    pending: string[];
	
	    static createFrom(source: any = {}) {
	        return new SignInSyncStatus(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.state = source["state"];
	        this.pending = source["pending"];
	    }
	}
	export class SignatureOption {
	    accountId: string;
	    accountName: string;
	    identityId: string;
	    name: string;
	    email: string;
	    textSignature: string;
	    htmlSignature: string;
	
	    static createFrom(source: any = {}) {
	        return new SignatureOption(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.accountId = source["accountId"];
	        this.accountName = source["accountName"];
	        this.identityId = source["identityId"];
	        this.name = source["name"];
	        this.email = source["email"];
	        this.textSignature = source["textSignature"];
	        this.htmlSignature = source["htmlSignature"];
	    }
	}
	export class SmartFolder {
	    id: string;
	    name: string;
	    unread: boolean;
	    flag: string;
	    tags: string[];
	    attachment: boolean;
	    from: string;
	    accounts: string[];
	    accountsElsewhere: number;
	    scope: string;
	
	    static createFrom(source: any = {}) {
	        return new SmartFolder(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.id = source["id"];
	        this.name = source["name"];
	        this.unread = source["unread"];
	        this.flag = source["flag"];
	        this.tags = source["tags"];
	        this.attachment = source["attachment"];
	        this.from = source["from"];
	        this.accounts = source["accounts"];
	        this.accountsElsewhere = source["accountsElsewhere"];
	        this.scope = source["scope"];
	    }
	}
	
	export class SpellCheckItem {
	    text: string;
	    langs: string[];
	
	    static createFrom(source: any = {}) {
	        return new SpellCheckItem(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.text = source["text"];
	        this.langs = source["langs"];
	    }
	}
	export class SpellcheckSettings {
	    supported: boolean;
	    languages: string[];
	    available: string[];
	
	    static createFrom(source: any = {}) {
	        return new SpellcheckSettings(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.supported = source["supported"];
	        this.languages = source["languages"];
	        this.available = source["available"];
	    }
	}
	export class SystemSyncStatus {
	    supported: boolean;
	    calendars: boolean;
	    contacts: boolean;
	
	    static createFrom(source: any = {}) {
	        return new SystemSyncStatus(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.supported = source["supported"];
	        this.calendars = source["calendars"];
	        this.contacts = source["contacts"];
	    }
	}
	export class TaskInput {
	    accountId: string;
	    id: string;
	    calendarId: string;
	    title: string;
	    description: string;
	    due: string;
	    dueAllDay: boolean;
	    priority: number;
	    completed: boolean;
	    progress: string;
	
	    static createFrom(source: any = {}) {
	        return new TaskInput(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.accountId = source["accountId"];
	        this.id = source["id"];
	        this.calendarId = source["calendarId"];
	        this.title = source["title"];
	        this.description = source["description"];
	        this.due = source["due"];
	        this.dueAllDay = source["dueAllDay"];
	        this.priority = source["priority"];
	        this.completed = source["completed"];
	        this.progress = source["progress"];
	    }
	}
	export class TaskItem {
	    accountId: string;
	    id: string;
	    calendarId: string;
	    title: string;
	    description: string;
	    due: string;
	    dueAllDay: boolean;
	    completed: boolean;
	    progress: string;
	    priority: number;
	    updated: string;
	    recurring: boolean;
	
	    static createFrom(source: any = {}) {
	        return new TaskItem(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.accountId = source["accountId"];
	        this.id = source["id"];
	        this.calendarId = source["calendarId"];
	        this.title = source["title"];
	        this.description = source["description"];
	        this.due = source["due"];
	        this.dueAllDay = source["dueAllDay"];
	        this.completed = source["completed"];
	        this.progress = source["progress"];
	        this.priority = source["priority"];
	        this.updated = source["updated"];
	        this.recurring = source["recurring"];
	    }
	}
	export class TemplateFill {
	    subject: string;
	    body: string;
	    isHtml: boolean;
	    to: string[];
	    cc: string[];
	    bcc: string[];
	    unresolved: string[];
	
	    static createFrom(source: any = {}) {
	        return new TemplateFill(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.subject = source["subject"];
	        this.body = source["body"];
	        this.isHtml = source["isHtml"];
	        this.to = source["to"];
	        this.cc = source["cc"];
	        this.bcc = source["bcc"];
	        this.unresolved = source["unresolved"];
	    }
	}
	export class UnreadFolders {
	    include: string[];
	    exclude: string[];
	
	    static createFrom(source: any = {}) {
	        return new UnreadFolders(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.include = source["include"];
	        this.exclude = source["exclude"];
	    }
	}
	export class UpdateInfo {
	    current: string;
	    available: boolean;
	    release?: update.Release;
	
	    static createFrom(source: any = {}) {
	        return new UpdateInfo(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.current = source["current"];
	        this.available = source["available"];
	        this.release = this.convertValues(source["release"], update.Release);
	    }
	
		convertValues(a: any, classs: any, asMap: boolean = false): any {
		    if (!a) {
		        return a;
		    }
		    if (a.slice && a.map) {
		        return (a as any[]).map(elem => this.convertValues(elem, classs));
		    } else if ("object" === typeof a) {
		        if (asMap) {
		            for (const key of Object.keys(a)) {
		                a[key] = new classs(a[key]);
		            }
		            return a;
		        }
		        return new classs(a);
		    }
		    return a;
		}
	}
	export class UploadedAttachment {
	    blobId: string;
	    type: string;
	    name: string;
	    size: number;
	
	    static createFrom(source: any = {}) {
	        return new UploadedAttachment(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.blobId = source["blobId"];
	        this.type = source["type"];
	        this.name = source["name"];
	        this.size = source["size"];
	    }
	}
	export class Vacation {
	    enabled: boolean;
	    fromDate: string;
	    toDate: string;
	    subject: string;
	    textBody: string;
	    htmlBody: string;
	
	    static createFrom(source: any = {}) {
	        return new Vacation(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.enabled = source["enabled"];
	        this.fromDate = source["fromDate"];
	        this.toDate = source["toDate"];
	        this.subject = source["subject"];
	        this.textBody = source["textBody"];
	        this.htmlBody = source["htmlBody"];
	    }
	}

}

export namespace notes {
	
	export class Node {
	    id: string;
	    parentId: string;
	    name: string;
	    directory: boolean;
	    blobId: string;
	    type: string;
	    size: number;
	    created?: number;
	    modified?: number;
	
	    static createFrom(source: any = {}) {
	        return new Node(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.id = source["id"];
	        this.parentId = source["parentId"];
	        this.name = source["name"];
	        this.directory = source["directory"];
	        this.blobId = source["blobId"];
	        this.type = source["type"];
	        this.size = source["size"];
	        this.created = source["created"];
	        this.modified = source["modified"];
	    }
	}
	export class Entry {
	    id: string;
	    vaultId: string;
	    parentId: string;
	    name: string;
	    directory: boolean;
	    attachment: boolean;
	    content?: string;
	    blobKey?: string;
	    type: string;
	    size: number;
	    revision: number;
	    modified: number;
	    created?: number;
	    status: string;
	    remoteId: string;
	    base?: Node;
	    baseHash?: string;
	    remote?: Node;
	    remoteContent?: string;
	    deleted: boolean;
	    originalParent?: string;
	    uncertain: boolean;
	    intent?: Node;
	    intentHash?: string;
	    syncError?: string;
	    syncDetail?: string;
	    syncAttempts?: number;
	    syncRetryAt?: number;
	    generated?: boolean;
	    path?: string;
	    snippet?: string;
	
	    static createFrom(source: any = {}) {
	        return new Entry(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.id = source["id"];
	        this.vaultId = source["vaultId"];
	        this.parentId = source["parentId"];
	        this.name = source["name"];
	        this.directory = source["directory"];
	        this.attachment = source["attachment"];
	        this.content = source["content"];
	        this.blobKey = source["blobKey"];
	        this.type = source["type"];
	        this.size = source["size"];
	        this.revision = source["revision"];
	        this.modified = source["modified"];
	        this.created = source["created"];
	        this.status = source["status"];
	        this.remoteId = source["remoteId"];
	        this.base = this.convertValues(source["base"], Node);
	        this.baseHash = source["baseHash"];
	        this.remote = this.convertValues(source["remote"], Node);
	        this.remoteContent = source["remoteContent"];
	        this.deleted = source["deleted"];
	        this.originalParent = source["originalParent"];
	        this.uncertain = source["uncertain"];
	        this.intent = this.convertValues(source["intent"], Node);
	        this.intentHash = source["intentHash"];
	        this.syncError = source["syncError"];
	        this.syncDetail = source["syncDetail"];
	        this.syncAttempts = source["syncAttempts"];
	        this.syncRetryAt = source["syncRetryAt"];
	        this.generated = source["generated"];
	        this.path = source["path"];
	        this.snippet = source["snippet"];
	    }
	
		convertValues(a: any, classs: any, asMap: boolean = false): any {
		    if (!a) {
		        return a;
		    }
		    if (a.slice && a.map) {
		        return (a as any[]).map(elem => this.convertValues(elem, classs));
		    } else if ("object" === typeof a) {
		        if (asMap) {
		            for (const key of Object.keys(a)) {
		                a[key] = new classs(a[key]);
		            }
		            return a;
		        }
		        return new classs(a);
		    }
		    return a;
		}
	}
	export class AttachmentResult {
	    entry: Entry;
	    relativePath: string;
	    markdown: string;
	
	    static createFrom(source: any = {}) {
	        return new AttachmentResult(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.entry = this.convertValues(source["entry"], Entry);
	        this.relativePath = source["relativePath"];
	        this.markdown = source["markdown"];
	    }
	
		convertValues(a: any, classs: any, asMap: boolean = false): any {
		    if (!a) {
		        return a;
		    }
		    if (a.slice && a.map) {
		        return (a as any[]).map(elem => this.convertValues(elem, classs));
		    } else if ("object" === typeof a) {
		        if (asMap) {
		            for (const key of Object.keys(a)) {
		                a[key] = new classs(a[key]);
		            }
		            return a;
		        }
		        return new classs(a);
		    }
		    return a;
		}
	}
	export class Config {
	    enabled: boolean;
	    allowRead: boolean;
	    allowWrite: boolean;
	
	    static createFrom(source: any = {}) {
	        return new Config(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.enabled = source["enabled"];
	        this.allowRead = source["allowRead"];
	        this.allowWrite = source["allowWrite"];
	    }
	}
	export class Diff {
	    local: Entry;
	    remote?: Node;
	    remoteContent: string;
	    remoteVersion: string;
	    stale: boolean;
	
	    static createFrom(source: any = {}) {
	        return new Diff(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.local = this.convertValues(source["local"], Entry);
	        this.remote = this.convertValues(source["remote"], Node);
	        this.remoteContent = source["remoteContent"];
	        this.remoteVersion = source["remoteVersion"];
	        this.stale = source["stale"];
	    }
	
		convertValues(a: any, classs: any, asMap: boolean = false): any {
		    if (!a) {
		        return a;
		    }
		    if (a.slice && a.map) {
		        return (a as any[]).map(elem => this.convertValues(elem, classs));
		    } else if ("object" === typeof a) {
		        if (asMap) {
		            for (const key of Object.keys(a)) {
		                a[key] = new classs(a[key]);
		            }
		            return a;
		        }
		        return new classs(a);
		    }
		    return a;
		}
	}
	export class Edit {
	    vaultId: string;
	    id: string;
	    parentId: string;
	    name: string;
	    content: string;
	    expectedRevision: number;
	    idempotencyKey: string;
	    unique?: boolean;
	
	    static createFrom(source: any = {}) {
	        return new Edit(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.vaultId = source["vaultId"];
	        this.id = source["id"];
	        this.parentId = source["parentId"];
	        this.name = source["name"];
	        this.content = source["content"];
	        this.expectedRevision = source["expectedRevision"];
	        this.idempotencyKey = source["idempotencyKey"];
	        this.unique = source["unique"];
	    }
	}
	
	export class ImportResult {
	    imported: number;
	    skipped: number;
	    savedLocally: boolean;
	
	    static createFrom(source: any = {}) {
	        return new ImportResult(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.imported = source["imported"];
	        this.skipped = source["skipped"];
	        this.savedLocally = source["savedLocally"];
	    }
	}
	export class ImportedFile {
	    path: string;
	    data: number[];
	
	    static createFrom(source: any = {}) {
	        return new ImportedFile(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.path = source["path"];
	        this.data = source["data"];
	    }
	}
	
	export class Problem {
	    id: string;
	    vaultId: string;
	    name: string;
	    path: string;
	    kind: string;
	    detail: string;
	    attempts: number;
	    directory: boolean;
	    attachment: boolean;
	    remoteOnly: boolean;
	
	    static createFrom(source: any = {}) {
	        return new Problem(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.id = source["id"];
	        this.vaultId = source["vaultId"];
	        this.name = source["name"];
	        this.path = source["path"];
	        this.kind = source["kind"];
	        this.detail = source["detail"];
	        this.attempts = source["attempts"];
	        this.directory = source["directory"];
	        this.attachment = source["attachment"];
	        this.remoteOnly = source["remoteOnly"];
	    }
	}
	export class Vault {
	    id: string;
	    accountId: string;
	    rootId: string;
	    name: string;
	    error: string;
	    syncedAt: number;
	    problems: number;
	
	    static createFrom(source: any = {}) {
	        return new Vault(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.id = source["id"];
	        this.accountId = source["accountId"];
	        this.rootId = source["rootId"];
	        this.name = source["name"];
	        this.error = source["error"];
	        this.syncedAt = source["syncedAt"];
	        this.problems = source["problems"];
	    }
	}

}

export namespace sieve {
	
	export class Action {
	    type: string;
	    value?: string;
	
	    static createFrom(source: any = {}) {
	        return new Action(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.type = source["type"];
	        this.value = source["value"];
	    }
	}
	export class Condition {
	    field: string;
	    comparator: string;
	    value: string[];
	    headerName?: string;
	
	    static createFrom(source: any = {}) {
	        return new Condition(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.field = source["field"];
	        this.comparator = source["comparator"];
	        this.value = source["value"];
	        this.headerName = source["headerName"];
	    }
	}
	export class Rule {
	    id: string;
	    name: string;
	    enabled: boolean;
	    matchType: string;
	    conditions: Condition[];
	    actions: Action[];
	    stopProcessing: boolean;
	
	    static createFrom(source: any = {}) {
	        return new Rule(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.id = source["id"];
	        this.name = source["name"];
	        this.enabled = source["enabled"];
	        this.matchType = source["matchType"];
	        this.conditions = this.convertValues(source["conditions"], Condition);
	        this.actions = this.convertValues(source["actions"], Action);
	        this.stopProcessing = source["stopProcessing"];
	    }
	
		convertValues(a: any, classs: any, asMap: boolean = false): any {
		    if (!a) {
		        return a;
		    }
		    if (a.slice && a.map) {
		        return (a as any[]).map(elem => this.convertValues(elem, classs));
		    } else if ("object" === typeof a) {
		        if (asMap) {
		            for (const key of Object.keys(a)) {
		                a[key] = new classs(a[key]);
		            }
		            return a;
		        }
		        return new classs(a);
		    }
		    return a;
		}
	}

}

export namespace smime {
	
	export class Certificate {
	    thumbprint: string;
	    subject: string;
	    issuer: string;
	    emails: string[];
	    // Go type: time
	    notBefore: any;
	    // Go type: time
	    notAfter: any;
	    problem: string;
	
	    static createFrom(source: any = {}) {
	        return new Certificate(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.thumbprint = source["thumbprint"];
	        this.subject = source["subject"];
	        this.issuer = source["issuer"];
	        this.emails = source["emails"];
	        this.notBefore = this.convertValues(source["notBefore"], null);
	        this.notAfter = this.convertValues(source["notAfter"], null);
	        this.problem = source["problem"];
	    }
	
		convertValues(a: any, classs: any, asMap: boolean = false): any {
		    if (!a) {
		        return a;
		    }
		    if (a.slice && a.map) {
		        return (a as any[]).map(elem => this.convertValues(elem, classs));
		    } else if ("object" === typeof a) {
		        if (asMap) {
		            for (const key of Object.keys(a)) {
		                a[key] = new classs(a[key]);
		            }
		            return a;
		        }
		        return new classs(a);
		    }
		    return a;
		}
	}
	export class Verification {
	    status: string;
	    signer?: Certificate;
	    // Go type: time
	    signedAt: any;
	    expired: boolean;
	    detail: string;
	
	    static createFrom(source: any = {}) {
	        return new Verification(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.status = source["status"];
	        this.signer = this.convertValues(source["signer"], Certificate);
	        this.signedAt = this.convertValues(source["signedAt"], null);
	        this.expired = source["expired"];
	        this.detail = source["detail"];
	    }
	
		convertValues(a: any, classs: any, asMap: boolean = false): any {
		    if (!a) {
		        return a;
		    }
		    if (a.slice && a.map) {
		        return (a as any[]).map(elem => this.convertValues(elem, classs));
		    } else if ("object" === typeof a) {
		        if (asMap) {
		            for (const key of Object.keys(a)) {
		                a[key] = new classs(a[key]);
		            }
		            return a;
		        }
		        return new classs(a);
		    }
		    return a;
		}
	}

}

export namespace store {
	
	export class Account {
	    id: string;
	    name: string;
	    isPersonal: boolean;
	    signIn: string;
	    signInHost: string;
	    primary: boolean;
	    features: capability.Features;
	    upstream?: upstream.Info;
	
	    static createFrom(source: any = {}) {
	        return new Account(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.id = source["id"];
	        this.name = source["name"];
	        this.isPersonal = source["isPersonal"];
	        this.signIn = source["signIn"];
	        this.signInHost = source["signInHost"];
	        this.primary = source["primary"];
	        this.features = this.convertValues(source["features"], capability.Features);
	        this.upstream = this.convertValues(source["upstream"], upstream.Info);
	    }
	
		convertValues(a: any, classs: any, asMap: boolean = false): any {
		    if (!a) {
		        return a;
		    }
		    if (a.slice && a.map) {
		        return (a as any[]).map(elem => this.convertValues(elem, classs));
		    } else if ("object" === typeof a) {
		        if (asMap) {
		            for (const key of Object.keys(a)) {
		                a[key] = new classs(a[key]);
		            }
		            return a;
		        }
		        return new classs(a);
		    }
		    return a;
		}
	}
	export class Address {
	    name?: string;
	    email?: string;
	
	    static createFrom(source: any = {}) {
	        return new Address(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.name = source["name"];
	        this.email = source["email"];
	    }
	}
	export class AddressBook {
	    accountId: string;
	    id: string;
	    name: string;
	    description: string;
	    sortOrder: number;
	    isSubscribed: boolean;
	    isDefault: boolean;
	    myRights: Record<string, boolean>;
	
	    static createFrom(source: any = {}) {
	        return new AddressBook(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.accountId = source["accountId"];
	        this.id = source["id"];
	        this.name = source["name"];
	        this.description = source["description"];
	        this.sortOrder = source["sortOrder"];
	        this.isSubscribed = source["isSubscribed"];
	        this.isDefault = source["isDefault"];
	        this.myRights = source["myRights"];
	    }
	}
	export class Attachment {
	    blobId: string;
	    partId: string;
	    name: string;
	    type: string;
	    size: number;
	    cid: string;
	    inline: boolean;
	
	    static createFrom(source: any = {}) {
	        return new Attachment(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.blobId = source["blobId"];
	        this.partId = source["partId"];
	        this.name = source["name"];
	        this.type = source["type"];
	        this.size = source["size"];
	        this.cid = source["cid"];
	        this.inline = source["inline"];
	    }
	}
	export class Calendar {
	    accountId: string;
	    id: string;
	    name: string;
	    description: string;
	    color: string;
	    sortOrder: number;
	    isVisible: boolean;
	    isSubscribed: boolean;
	    isDefault: boolean;
	    myRights: Record<string, boolean>;
	
	    static createFrom(source: any = {}) {
	        return new Calendar(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.accountId = source["accountId"];
	        this.id = source["id"];
	        this.name = source["name"];
	        this.description = source["description"];
	        this.color = source["color"];
	        this.sortOrder = source["sortOrder"];
	        this.isVisible = source["isVisible"];
	        this.isSubscribed = source["isSubscribed"];
	        this.isDefault = source["isDefault"];
	        this.myRights = source["myRights"];
	    }
	}
	export class ContactSummary {
	    accountId: string;
	    id: string;
	    addressBookIds: string[];
	    displayName: string;
	    organization: string;
	    email: string;
	    phone: string;
	    kind: string;
	    keywords: string[];
	    hasPhoto: boolean;
	    sortName: string;
	
	    static createFrom(source: any = {}) {
	        return new ContactSummary(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.accountId = source["accountId"];
	        this.id = source["id"];
	        this.addressBookIds = source["addressBookIds"];
	        this.displayName = source["displayName"];
	        this.organization = source["organization"];
	        this.email = source["email"];
	        this.phone = source["phone"];
	        this.kind = source["kind"];
	        this.keywords = source["keywords"];
	        this.hasPhoto = source["hasPhoto"];
	        this.sortName = source["sortName"];
	    }
	}
	export class Unsubscribe {
	    http: string;
	    mailto: string;
	    oneClick: boolean;
	    receiptTo: string;
	
	    static createFrom(source: any = {}) {
	        return new Unsubscribe(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.http = source["http"];
	        this.mailto = source["mailto"];
	        this.oneClick = source["oneClick"];
	        this.receiptTo = source["receiptTo"];
	    }
	}
	export class EmailDetail {
	    accountId: string;
	    id: string;
	    threadId: string;
	    subject: string;
	    from: Address[];
	    to: Address[];
	    // Go type: time
	    receivedAt: any;
	    preview: string;
	    hasAttachment: boolean;
	    signed: boolean;
	    attachmentNames?: string[];
	    code?: string;
	    size: number;
	    isUnread: boolean;
	    isFlagged: boolean;
	    isDraft: boolean;
	    isPinned: boolean;
	    isCompleted: boolean;
	    labels: string[];
	    threadCount: number;
	    draftCount: number;
	    mailboxIds?: string[];
	    cc: Address[];
	    bcc: Address[];
	    replyTo: Address[];
	    blobId: string;
	    messageId: string;
	    inReplyTo: string;
	    attachments: Attachment[];
	    bodyText: string;
	    bodyHtml: string;
	    bodyFetched: boolean;
	    unsubscribe?: Unsubscribe;
	    mdnSent: boolean;
	
	    static createFrom(source: any = {}) {
	        return new EmailDetail(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.accountId = source["accountId"];
	        this.id = source["id"];
	        this.threadId = source["threadId"];
	        this.subject = source["subject"];
	        this.from = this.convertValues(source["from"], Address);
	        this.to = this.convertValues(source["to"], Address);
	        this.receivedAt = this.convertValues(source["receivedAt"], null);
	        this.preview = source["preview"];
	        this.hasAttachment = source["hasAttachment"];
	        this.signed = source["signed"];
	        this.attachmentNames = source["attachmentNames"];
	        this.code = source["code"];
	        this.size = source["size"];
	        this.isUnread = source["isUnread"];
	        this.isFlagged = source["isFlagged"];
	        this.isDraft = source["isDraft"];
	        this.isPinned = source["isPinned"];
	        this.isCompleted = source["isCompleted"];
	        this.labels = source["labels"];
	        this.threadCount = source["threadCount"];
	        this.draftCount = source["draftCount"];
	        this.mailboxIds = source["mailboxIds"];
	        this.cc = this.convertValues(source["cc"], Address);
	        this.bcc = this.convertValues(source["bcc"], Address);
	        this.replyTo = this.convertValues(source["replyTo"], Address);
	        this.blobId = source["blobId"];
	        this.messageId = source["messageId"];
	        this.inReplyTo = source["inReplyTo"];
	        this.attachments = this.convertValues(source["attachments"], Attachment);
	        this.bodyText = source["bodyText"];
	        this.bodyHtml = source["bodyHtml"];
	        this.bodyFetched = source["bodyFetched"];
	        this.unsubscribe = this.convertValues(source["unsubscribe"], Unsubscribe);
	        this.mdnSent = source["mdnSent"];
	    }
	
		convertValues(a: any, classs: any, asMap: boolean = false): any {
		    if (!a) {
		        return a;
		    }
		    if (a.slice && a.map) {
		        return (a as any[]).map(elem => this.convertValues(elem, classs));
		    } else if ("object" === typeof a) {
		        if (asMap) {
		            for (const key of Object.keys(a)) {
		                a[key] = new classs(a[key]);
		            }
		            return a;
		        }
		        return new classs(a);
		    }
		    return a;
		}
	}
	export class EmailLocation {
	    mailboxId: string;
	    index: number;
	
	    static createFrom(source: any = {}) {
	        return new EmailLocation(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.mailboxId = source["mailboxId"];
	        this.index = source["index"];
	    }
	}
	export class EmailPlacement {
	    id: string;
	    mailboxIds: string[];
	    junk: boolean;
	    notJunk: boolean;
	
	    static createFrom(source: any = {}) {
	        return new EmailPlacement(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.id = source["id"];
	        this.mailboxIds = source["mailboxIds"];
	        this.junk = source["junk"];
	        this.notJunk = source["notJunk"];
	    }
	}
	export class EmailSummary {
	    accountId: string;
	    id: string;
	    threadId: string;
	    subject: string;
	    from: Address[];
	    to: Address[];
	    // Go type: time
	    receivedAt: any;
	    preview: string;
	    hasAttachment: boolean;
	    signed: boolean;
	    attachmentNames?: string[];
	    code?: string;
	    size: number;
	    isUnread: boolean;
	    isFlagged: boolean;
	    isDraft: boolean;
	    isPinned: boolean;
	    isCompleted: boolean;
	    labels: string[];
	    threadCount: number;
	    draftCount: number;
	    mailboxIds?: string[];
	
	    static createFrom(source: any = {}) {
	        return new EmailSummary(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.accountId = source["accountId"];
	        this.id = source["id"];
	        this.threadId = source["threadId"];
	        this.subject = source["subject"];
	        this.from = this.convertValues(source["from"], Address);
	        this.to = this.convertValues(source["to"], Address);
	        this.receivedAt = this.convertValues(source["receivedAt"], null);
	        this.preview = source["preview"];
	        this.hasAttachment = source["hasAttachment"];
	        this.signed = source["signed"];
	        this.attachmentNames = source["attachmentNames"];
	        this.code = source["code"];
	        this.size = source["size"];
	        this.isUnread = source["isUnread"];
	        this.isFlagged = source["isFlagged"];
	        this.isDraft = source["isDraft"];
	        this.isPinned = source["isPinned"];
	        this.isCompleted = source["isCompleted"];
	        this.labels = source["labels"];
	        this.threadCount = source["threadCount"];
	        this.draftCount = source["draftCount"];
	        this.mailboxIds = source["mailboxIds"];
	    }
	
		convertValues(a: any, classs: any, asMap: boolean = false): any {
		    if (!a) {
		        return a;
		    }
		    if (a.slice && a.map) {
		        return (a as any[]).map(elem => this.convertValues(elem, classs));
		    } else if ("object" === typeof a) {
		        if (asMap) {
		            for (const key of Object.keys(a)) {
		                a[key] = new classs(a[key]);
		            }
		            return a;
		        }
		        return new classs(a);
		    }
		    return a;
		}
	}
	export class FileNode {
	    accountId: string;
	    id: string;
	    parentId: string;
	    name: string;
	    isDirectory: boolean;
	    contentType: string;
	    blobId: string;
	    size: number;
	    created: number;
	    modified: number;
	    role: string;
	    myRights: Record<string, boolean>;
	
	    static createFrom(source: any = {}) {
	        return new FileNode(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.accountId = source["accountId"];
	        this.id = source["id"];
	        this.parentId = source["parentId"];
	        this.name = source["name"];
	        this.isDirectory = source["isDirectory"];
	        this.contentType = source["contentType"];
	        this.blobId = source["blobId"];
	        this.size = source["size"];
	        this.created = source["created"];
	        this.modified = source["modified"];
	        this.role = source["role"];
	        this.myRights = source["myRights"];
	    }
	}
	export class Mailbox {
	    id: string;
	    parentId: string;
	    name: string;
	    role: string;
	    kind: string;
	    sortOrder: number;
	    totalEmails: number;
	    unreadEmails: number;
	    totalThreads: number;
	    unreadThreads: number;
	    myRights: Record<string, boolean>;
	    isSubscribed: boolean;
	
	    static createFrom(source: any = {}) {
	        return new Mailbox(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.id = source["id"];
	        this.parentId = source["parentId"];
	        this.name = source["name"];
	        this.role = source["role"];
	        this.kind = source["kind"];
	        this.sortOrder = source["sortOrder"];
	        this.totalEmails = source["totalEmails"];
	        this.unreadEmails = source["unreadEmails"];
	        this.totalThreads = source["totalThreads"];
	        this.unreadThreads = source["unreadThreads"];
	        this.myRights = source["myRights"];
	        this.isSubscribed = source["isSubscribed"];
	    }
	}
	export class Recipient {
	    name: string;
	    email: string;
	    recent?: boolean;
	
	    static createFrom(source: any = {}) {
	        return new Recipient(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.name = source["name"];
	        this.email = source["email"];
	        this.recent = source["recent"];
	    }
	}
	export class Template {
	    id: string;
	    name: string;
	    category: string;
	    subject: string;
	    body: string;
	    isHtml: boolean;
	    defaultTo: string[];
	    defaultCc: string[];
	    defaultBcc: string[];
	    identityId: string;
	    isFavorite: boolean;
	    createdAt: number;
	    updatedAt: number;
	
	    static createFrom(source: any = {}) {
	        return new Template(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.id = source["id"];
	        this.name = source["name"];
	        this.category = source["category"];
	        this.subject = source["subject"];
	        this.body = source["body"];
	        this.isHtml = source["isHtml"];
	        this.defaultTo = source["defaultTo"];
	        this.defaultCc = source["defaultCc"];
	        this.defaultBcc = source["defaultBcc"];
	        this.identityId = source["identityId"];
	        this.isFavorite = source["isFavorite"];
	        this.createdAt = source["createdAt"];
	        this.updatedAt = source["updatedAt"];
	    }
	}

}

export namespace syncer {
	
	export class AuthResult {
	    method: string;
	    result: string;
	    detail: string;
	    policy: string;
	
	    static createFrom(source: any = {}) {
	        return new AuthResult(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.method = source["method"];
	        this.result = source["result"];
	        this.detail = source["detail"];
	        this.policy = source["policy"];
	    }
	}
	export class HeaderInfo {
	    // Go type: time
	    sentAt?: any;
	    sender: store.Address[];
	    references: string[];
	    deliveredTo: string[];
	    contentType: string;
	    authServer: string;
	    auth: AuthResult[];
	    spamVerdict: string;
	    spamScore: string;
	
	    static createFrom(source: any = {}) {
	        return new HeaderInfo(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.sentAt = this.convertValues(source["sentAt"], null);
	        this.sender = this.convertValues(source["sender"], store.Address);
	        this.references = source["references"];
	        this.deliveredTo = source["deliveredTo"];
	        this.contentType = source["contentType"];
	        this.authServer = source["authServer"];
	        this.auth = this.convertValues(source["auth"], AuthResult);
	        this.spamVerdict = source["spamVerdict"];
	        this.spamScore = source["spamScore"];
	    }
	
		convertValues(a: any, classs: any, asMap: boolean = false): any {
		    if (!a) {
		        return a;
		    }
		    if (a.slice && a.map) {
		        return (a as any[]).map(elem => this.convertValues(elem, classs));
		    } else if ("object" === typeof a) {
		        if (asMap) {
		            for (const key of Object.keys(a)) {
		                a[key] = new classs(a[key]);
		            }
		            return a;
		        }
		        return new classs(a);
		    }
		    return a;
		}
	}

}

export namespace update {
	
	export class Release {
	    version: string;
	    notes: string;
	    url: string;
	    // Go type: time
	    publishedAt: any;
	    assetName: string;
	    assetUrl: string;
	    assetSize: number;
	
	    static createFrom(source: any = {}) {
	        return new Release(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.version = source["version"];
	        this.notes = source["notes"];
	        this.url = source["url"];
	        this.publishedAt = this.convertValues(source["publishedAt"], null);
	        this.assetName = source["assetName"];
	        this.assetUrl = source["assetUrl"];
	        this.assetSize = source["assetSize"];
	    }
	
		convertValues(a: any, classs: any, asMap: boolean = false): any {
		    if (!a) {
		        return a;
		    }
		    if (a.slice && a.map) {
		        return (a as any[]).map(elem => this.convertValues(elem, classs));
		    } else if ("object" === typeof a) {
		        if (asMap) {
		            for (const key of Object.keys(a)) {
		                a[key] = new classs(a[key]);
		            }
		            return a;
		        }
		        return new classs(a);
		    }
		    return a;
		}
	}

}

export namespace upstream {
	
	export class Progress {
	    done: number;
	    total: number;
	
	    static createFrom(source: any = {}) {
	        return new Progress(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.done = source["done"];
	        this.total = source["total"];
	    }
	}
	export class Info {
	    kind: string;
	    status: string;
	    statusSince: string;
	    code: number;
	    reauthUrl: string;
	    initialSync?: Progress;
	
	    static createFrom(source: any = {}) {
	        return new Info(source);
	    }
	
	    constructor(source: any = {}) {
	        if ('string' === typeof source) source = JSON.parse(source);
	        this.kind = source["kind"];
	        this.status = source["status"];
	        this.statusSince = source["statusSince"];
	        this.code = source["code"];
	        this.reauthUrl = source["reauthUrl"];
	        this.initialSync = this.convertValues(source["initialSync"], Progress);
	    }
	
		convertValues(a: any, classs: any, asMap: boolean = false): any {
		    if (!a) {
		        return a;
		    }
		    if (a.slice && a.map) {
		        return (a as any[]).map(elem => this.convertValues(elem, classs));
		    } else if ("object" === typeof a) {
		        if (asMap) {
		            for (const key of Object.keys(a)) {
		                a[key] = new classs(a[key]);
		            }
		            return a;
		        }
		        return new classs(a);
		    }
		    return a;
		}
	}

}

